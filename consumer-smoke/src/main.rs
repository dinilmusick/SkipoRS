//! Standalone consumer, importing only the public APIs of installed/resolved crates.
use floksrs::controls::{Action, Kind, Widget};
use frnlrs::semantic::Data;
use kloksrs::registry::{ServiceDefinition, ServiceState};
use skipo_rs::application::{
    Application, Error, Host, Input, NativeService, Phase, Step, Workflow,
};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

struct NativeHost;
impl Host for NativeHost {
    fn now_ms(&self) -> Result<u64, String> {
        Ok(1234)
    }
}
struct PartialStart {
    cleanup_calls: Arc<AtomicUsize>,
}
impl NativeService for PartialStart {
    fn start(&mut self) -> Result<(), String> {
        Err("partially allocated before failure".into())
    }
    fn stop(&mut self) -> Result<(), String> {
        if self.cleanup_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Err("initial cleanup failed".into())
        } else {
            Ok(())
        }
    }
    fn dispose(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn invoke(&mut self, _: Data) -> Result<Data, String> {
        Err("unavailable".into())
    }
}
fn main() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&calls);
    let mut app = Application::new("standalone-consumer", "1").unwrap();
    app.require_host("clock").unwrap();
    app.register_krnl(
        ServiceDefinition::new("one", "1")
            .unwrap()
            .with_capability("numeric.increment"),
        move |value: Data| match value {
            Data::Integer(v) => {
                observed.fetch_add(1, Ordering::SeqCst);
                v.checked_add(1)
                    .map(Data::Integer)
                    .ok_or_else(|| "overflow".to_owned())
            }
            _ => Err("integer required".to_owned()),
        },
    )
    .unwrap();
    app.register_krnl(
        ServiceDefinition::new("two", "1")
            .unwrap()
            .with_capability("numeric.double")
            .with_dependency("one"),
        |value: Data| match value {
            Data::Integer(v) => v
                .checked_mul(2)
                .map(Data::Integer)
                .ok_or_else(|| "overflow".to_owned()),
            _ => Err("integer required".to_owned()),
        },
    )
    .unwrap();

    assert_eq!(app.discover("numeric.increment"), vec!["one".to_owned()]);
    assert_eq!(app.start(), Err(Error::MissingHost("clock".into())));
    assert_eq!(app.invoke("one", Data::Integer(20)), Err(Error::NotRunning));
    app.inject_host(Box::new(NativeHost), BTreeSet::from(["clock".to_owned()]))
        .unwrap();
    assert_eq!(app.host().unwrap().now_ms(), Ok(1234));
    assert!(app
        .host()
        .unwrap()
        .request("https://example.test", &[])
        .is_err());
    assert!(app.host().unwrap().read_workspace("missing").is_err());
    app.start().unwrap();
    assert_eq!(app.state("two"), Ok(ServiceState::Running));

    let flow = Workflow {
        id: "external".into(),
        steps: vec![
            Step::new("a", "one", Input::Literal(Data::Integer(20))),
            Step::new("b", "two", Input::FromStep("a".into())).after("a"),
        ],
    };
    let flag = AtomicBool::new(false);
    assert_eq!(
        app.execute_workflow(&flow, "real", &flag).unwrap()["b"],
        Data::Integer(42)
    );
    assert_eq!(
        app.execute_workflow(&flow, "real", &flag).unwrap()["b"],
        Data::Integer(42)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let mut cycle = flow.clone();
    cycle.steps[0].dependencies.insert("b".to_owned());
    assert!(matches!(app.workflow_plan(&cycle), Err(Error::Invalid(_))));
    let mut bad = flow.clone();
    bad.steps[0].input = Input::Literal(Data::Text("not-an-integer".into()));
    assert!(matches!(
        app.execute_workflow(&bad, "bad", &flag),
        Err(Error::Workflow { step, .. }) if step == "a"
    ));
    assert_eq!(
        app.execute_workflow(&flow, "cancelled", &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );

    // Real Floks semantic event -> Frnl state/event -> Skipo command -> Krnl execution.
    app.bind_widget(Widget::new("trigger", Kind::Button, None), "one")
        .unwrap();
    assert_eq!(
        app.dispatch_widget("trigger", Action::Activate, Data::Integer(41)),
        Ok(Data::Integer(42))
    );
    let state = &app.ui.runtime.entity("trigger").unwrap().data;
    assert_eq!(state.get("command_success"), Some(&Data::Bool(true)));
    assert_eq!(state.get("command_output"), Some(&Data::Integer(42)));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(matches!(
        app.dispatch_widget("trigger", Action::Activate, Data::Text("bad".into())),
        Err(Error::Service {
            operation: "invoke",
            ..
        })
    ));
    let state = &app.ui.runtime.entity("trigger").unwrap().data;
    assert_eq!(state.get("command_success"), Some(&Data::Bool(false)));
    assert!(matches!(state.get("command_error"), Some(Data::Text(_))));
    assert_eq!(app.unmount_widget("trigger"), Ok(1));
    assert!(!app.command_results.contains_key("trigger"));

    app.stop().unwrap();
    app.stop().unwrap();
    assert_eq!(app.invoke("one", Data::Integer(1)), Err(Error::NotRunning));
    app.start().unwrap();
    app.dispose().unwrap();
    app.dispose().unwrap();
    assert_eq!(app.start(), Err(Error::Disposed));

    // Independent negative consumer: a missing dependency can never start.
    let mut missing = Application::new("bad-graph", "1").unwrap();
    missing
        .register_krnl(
            ServiceDefinition::new("orphan", "1")
                .unwrap()
                .with_dependency("unknown"),
            |value: Data| Ok::<_, String>(value),
        )
        .unwrap();
    assert!(matches!(missing.start(), Err(Error::Registry(_))));
    missing.dispose().unwrap();

    // Real startup failure followed by failure to clean up must retain dependencies.
    let cleanup = Arc::new(AtomicUsize::new(0));
    let mut recovery = Application::new("recovery", "1").unwrap();
    recovery
        .register_krnl(
            ServiceDefinition::new("base", "1").unwrap(),
            |value: Data| Ok::<_, String>(value),
        )
        .unwrap();
    recovery
        .register(
            ServiceDefinition::new("partial", "1")
                .unwrap()
                .with_dependency("base"),
            PartialStart {
                cleanup_calls: Arc::clone(&cleanup),
            },
        )
        .unwrap();
    assert!(matches!(
        recovery.start(),
        Err(Error::Service {
            operation: "start_rollback",
            ..
        })
    ));
    assert_eq!(recovery.phase(), Phase::Degraded);
    assert_eq!(recovery.state("base"), Ok(ServiceState::Running));
    assert_eq!(
        recovery.start(),
        Err(Error::Invalid("stop recovery required before restart"))
    );
    recovery.stop().unwrap();
    assert_eq!(cleanup.load(Ordering::SeqCst), 2);
    assert_eq!(recovery.state("base"), Ok(ServiceState::Stopped));
    recovery.dispose().unwrap();

    // Bounded idempotent transient retry calls actual service functionality twice.
    let retries = Arc::new(AtomicUsize::new(0));
    let attempt_counter = Arc::clone(&retries);
    let mut retry_app = Application::new("retry", "1").unwrap();
    retry_app
        .register_krnl(
            ServiceDefinition::new("transient", "1").unwrap(),
            move |value: Data| {
                if attempt_counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err("transient".into())
                } else {
                    Ok(value)
                }
            },
        )
        .unwrap();
    retry_app.start().unwrap();
    let retry_flow = Workflow {
        id: "retry-flow".into(),
        steps: vec![
            Step::new("only", "transient", Input::Literal(Data::Integer(7))).retry_idempotent(1),
        ],
    };
    assert_eq!(
        retry_app
            .execute_workflow(&retry_flow, "try", &flag)
            .unwrap()["only"],
        Data::Integer(7)
    );
    assert_eq!(retries.load(Ordering::SeqCst), 2);
    retry_app.dispose().unwrap();
}
