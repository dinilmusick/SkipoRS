use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use floksrs::controls::{Action, Kind, Widget};
use frnlrs::semantic::Data;
use kloksrs::registry::{ServiceDefinition, ServiceState};
use skipo_rs::application::{
    Application, Error, Host, Input, NativeService, Phase, Step, Workflow,
};

fn application() -> Application {
    let mut app = Application::new("demo", "1.0.0").unwrap();
    app.register_krnl(
        ServiceDefinition::new("double", "1")
            .unwrap()
            .with_capability("math"),
        |data: Data| match data {
            Data::Integer(v) => v
                .checked_mul(2)
                .map(Data::Integer)
                .ok_or_else(|| "overflow".into()),
            _ => Err("expected integer".into()),
        },
    )
    .unwrap();
    app.register_krnl(
        ServiceDefinition::new("increment", "1")
            .unwrap()
            .with_dependency("double"),
        |data: Data| match data {
            Data::Integer(v) => v
                .checked_add(1)
                .map(Data::Integer)
                .ok_or_else(|| "overflow".into()),
            _ => Err("expected integer".into()),
        },
    )
    .unwrap();
    app
}
fn workflow() -> Workflow {
    Workflow {
        id: "math".into(),
        steps: vec![
            Step::new("first", "double", Input::Literal(Data::Integer(7))),
            Step::new("next", "increment", Input::FromStep("first".into())).after("first"),
        ],
    }
}
#[test]
fn real_services_dag_and_lifecycle() {
    let mut app = application();
    assert_eq!(app.discover("math"), vec!["double"]);
    assert_eq!(
        app.invoke("double", Data::Integer(2)),
        Err(Error::NotRunning)
    );
    app.start().unwrap();
    assert_eq!(app.state("increment"), Ok(ServiceState::Running));
    let values = app
        .execute_workflow(&workflow(), "run-1", &AtomicBool::new(false))
        .unwrap();
    assert_eq!(values["first"], Data::Integer(14));
    assert_eq!(values["next"], Data::Integer(15));
    app.stop().unwrap();
    app.stop().unwrap();
    app.start().unwrap();
    app.dispose().unwrap();
    app.dispose().unwrap();
    assert_eq!(app.phase(), Phase::Disposed);
    assert_eq!(app.start(), Err(Error::Disposed));
}
#[test]
fn negative_graph_data_and_cancellation() {
    let mut app = application();
    let mut flow = workflow();
    flow.steps[0].dependencies.insert("next".into());
    assert!(matches!(app.workflow_plan(&flow), Err(Error::Invalid(_))));
    flow.steps[0].dependencies.clear();
    flow.steps[1].dependencies.clear();
    assert!(matches!(app.workflow_plan(&flow), Err(Error::Invalid(_))));
    flow.steps[1].dependencies.insert("not-present".into());
    assert!(matches!(app.workflow_plan(&flow), Err(Error::Invalid(_))));
    app.start().unwrap();
    let mut bad = workflow();
    bad.steps[0].input = Input::Literal(Data::Text("bad".into()));
    assert!(
        matches!(app.execute_workflow(&bad, "bad", &AtomicBool::new(false)),
        Err(Error::Workflow { step, .. }) if step == "first")
    );
    assert_eq!(
        app.execute_workflow(&workflow(), "stop", &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
    assert!(matches!(
        app.invoke("double", Data::Integer(i64::MAX)),
        Err(Error::Service { .. })
    ));
    let mut retry = workflow();
    retry.steps[0].retries = 1;
    assert_eq!(
        app.workflow_plan(&retry),
        Err(Error::Invalid("unsafe retry policy"))
    );
    retry.steps[0].idempotent = true;
    assert!(app.workflow_plan(&retry).is_ok());
}
struct Broken;
impl NativeService for Broken {
    fn start(&mut self) -> Result<(), String> {
        Err("failure".into())
    }
    fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn dispose(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn invoke(&mut self, _: Data) -> Result<Data, String> {
        Err("failure".into())
    }
}
#[test]
fn missing_dependency_and_startup_rollback() {
    let mut missing = Application::new("broken", "1").unwrap();
    missing
        .register(
            ServiceDefinition::new("orphan", "1")
                .unwrap()
                .with_dependency("unknown"),
            Broken,
        )
        .unwrap();
    assert!(matches!(missing.start(), Err(Error::Registry(_))));
    let mut app = Application::new("a", "1").unwrap();
    app.register_krnl(ServiceDefinition::new("base", "1").unwrap(), |x: Data| {
        Ok::<_, String>(x)
    })
    .unwrap();
    app.register(
        ServiceDefinition::new("broken", "1")
            .unwrap()
            .with_dependency("base"),
        Broken,
    )
    .unwrap();
    assert!(matches!(app.start(), Err(Error::Service { id, .. }) if id == "broken"));
    assert_eq!(app.state("base"), Ok(ServiceState::Stopped));
    assert_eq!(app.phase(), Phase::Stopped);
}
struct TestHost;
impl Host for TestHost {
    fn now_ms(&self) -> Result<u64, String> {
        Ok(42)
    }
}
#[test]
fn host_and_ui_flow_fail_closed_and_cleanup() {
    let mut app = application();
    app.require_host("clock").unwrap();
    assert_eq!(app.start(), Err(Error::MissingHost("clock".into())));
    app.inject_host(Box::new(TestHost), BTreeSet::from(["clock".into()]))
        .unwrap();
    assert!(app.host().unwrap().request("url", &[]).is_err());
    app.start().unwrap();
    app.bind_widget(Widget::new("trigger", Kind::Button, None), "double")
        .unwrap();
    assert_eq!(
        app.dispatch_widget("trigger", Action::Activate, Data::Integer(4)),
        Ok(Data::Integer(8))
    );
    assert_eq!(
        app.command_results.get("trigger"),
        Some(&Ok(Data::Integer(8)))
    );
    let state = &app.ui.runtime.entity("trigger").unwrap().data;
    assert_eq!(state.get("command_success"), Some(&Data::Bool(true)));
    assert_eq!(state.get("command_output"), Some(&Data::Integer(8)));
    assert_eq!(state.get("command_error"), Some(&Data::Null));
    assert!(matches!(
        app.dispatch_widget("trigger", Action::Activate, Data::Text("invalid".into())),
        Err(Error::Service {
            operation: "invoke",
            ..
        })
    ));
    let state = &app.ui.runtime.entity("trigger").unwrap().data;
    assert_eq!(state.get("command_success"), Some(&Data::Bool(false)));
    assert_eq!(state.get("command_output"), Some(&Data::Null));
    assert!(matches!(state.get("command_error"), Some(Data::Text(_))));
    assert_eq!(app.unmount_widget("trigger"), Ok(1));
    assert!(!app.command_results.contains_key("trigger"));
    assert!(matches!(
        app.dispatch_widget("trigger", Action::Activate, Data::Null),
        Err(Error::Ui(_))
    ));
}
#[test]
fn workflow_correlation_is_idempotent() {
    let count = Arc::new(AtomicUsize::new(0));
    let shared = Arc::clone(&count);
    let mut app = Application::new("a", "1").unwrap();
    app.register_krnl(
        ServiceDefinition::new("count", "1").unwrap(),
        move |x: Data| {
            shared.fetch_add(1, Ordering::SeqCst);
            Ok::<_, String>(x)
        },
    )
    .unwrap();
    app.start().unwrap();
    let flow = Workflow {
        id: "one".into(),
        steps: vec![Step::new("only", "count", Input::Literal(Data::Integer(5)))],
    };
    let flag = AtomicBool::new(false);
    assert_eq!(
        app.execute_workflow(&flow, "c", &flag).unwrap()["only"],
        Data::Integer(5)
    );
    assert_eq!(
        app.execute_workflow(&flow, "c", &flag).unwrap()["only"],
        Data::Integer(5)
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let mut changed = flow.clone();
    changed.steps[0].input = Input::Literal(Data::Integer(6));
    assert_eq!(
        app.execute_workflow(&changed, "c", &flag),
        Err(Error::Invalid("correlation reused for changed workflow"))
    );
}
#[test]
fn downstream_app_does_not_require_database_credentials() {
    use skipo_rs::app_env::{app_env_example, validate_app_env};
    assert_eq!(validate_app_env(app_env_example()), Ok(()));
    assert!(validate_app_env("APP_URL=https://example.test\n").is_ok());
    assert!(validate_app_env(
        "APP_URL=https://example.test\nSYSTEM_DATABASE_URL=postgres://secret\n"
    )
    .is_err());
    assert!(validate_app_env("APP_URL=https://one\nAPP_URL=https://two\n").is_err());
    assert!(validate_app_env("").is_err());
}

struct FlakyStop {
    failures: usize,
}
impl NativeService for FlakyStop {
    fn start(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&mut self) -> Result<(), String> {
        if self.failures > 0 {
            self.failures -= 1;
            Err("dependent cannot stop".into())
        } else {
            Ok(())
        }
    }
    fn dispose(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn invoke(&mut self, value: Data) -> Result<Data, String> {
        Ok(value)
    }
}
#[test]
fn failed_teardown_preserves_dependencies_and_blocks_restart_until_recovered() {
    let mut app = Application::new("test", "1").unwrap();
    app.register_krnl(ServiceDefinition::new("base", "1").unwrap(), |v: Data| {
        Ok::<_, String>(v)
    })
    .unwrap();
    app.register(
        ServiceDefinition::new("dependent", "1")
            .unwrap()
            .with_dependency("base"),
        FlakyStop { failures: 1 },
    )
    .unwrap();
    app.start().unwrap();
    assert!(
        matches!(app.stop(), Err(Error::Service { id, operation: "stop", .. }) if id == "dependent")
    );
    assert_eq!(app.phase(), Phase::Degraded);
    // Failed dependent still owns resources, so its dependency must remain running.
    assert_eq!(app.state("base"), Ok(ServiceState::Running));
    assert_eq!(
        app.start(),
        Err(Error::Invalid("stop recovery required before restart"))
    );
    assert_eq!(app.invoke("base", Data::Null), Err(Error::NotRunning));
    app.stop().unwrap();
    assert_eq!(app.state("base"), Ok(ServiceState::Stopped));
    app.dispose().unwrap();
}

#[test]
fn typed_field_mapping_propagates_real_output_and_reports_missing_fields() {
    let mut app = Application::new("fields", "1").unwrap();
    app.register_krnl(
        ServiceDefinition::new("produce", "1").unwrap(),
        |_: Data| {
            Ok::<_, String>(Data::Object(std::collections::BTreeMap::from([(
                "value".to_owned(),
                Data::Integer(5),
            )])))
        },
    )
    .unwrap();
    app.register_krnl(
        ServiceDefinition::new("consume", "1")
            .unwrap()
            .with_dependency("produce"),
        |data: Data| match data {
            Data::Integer(value) => Ok(Data::Integer(value * 3)),
            _ => Err("expected mapped integer".to_owned()),
        },
    )
    .unwrap();
    app.start().unwrap();
    let flow = Workflow {
        id: "mapped".into(),
        steps: vec![
            Step::new("a", "produce", Input::Literal(Data::Null)),
            Step::new(
                "b",
                "consume",
                Input::FromField {
                    step: "a".into(),
                    field: "value".into(),
                },
            )
            .after("a"),
        ],
    };
    let cancelled = AtomicBool::new(false);
    assert_eq!(
        app.execute_workflow(&flow, "field", &cancelled).unwrap()["b"],
        Data::Integer(15)
    );
    let mut absent = flow.clone();
    if let Input::FromField { field, .. } = &mut absent.steps[1].input {
        *field = "missing".into();
    }
    assert!(matches!(
        app.execute_workflow(&absent, "missing", &cancelled),
        Err(Error::Workflow { step, .. }) if step == "b"
    ));
    let mut undeclared = flow.clone();
    undeclared.steps[1].dependencies.clear();
    assert_eq!(
        app.workflow_plan(&undeclared),
        Err(Error::Invalid("implicit output dependency"))
    );
}
#[test]
fn bounded_retry_and_between_operations_cancellation() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&attempts);
    let mut retry = Application::new("retry", "1").unwrap();
    retry
        .register_krnl(
            ServiceDefinition::new("transient", "1").unwrap(),
            move |data: Data| {
                if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err("transient".into())
                } else {
                    Ok(data)
                }
            },
        )
        .unwrap();
    retry.start().unwrap();
    let flow = Workflow {
        id: "retry".into(),
        steps: vec![
            Step::new("one", "transient", Input::Literal(Data::Integer(8))).retry_idempotent(1),
        ],
    };
    assert_eq!(
        retry
            .execute_workflow(&flow, "try", &AtomicBool::new(false))
            .unwrap()["one"],
        Data::Integer(8)
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let signal = Arc::new(AtomicBool::new(false));
    let host_signal = Arc::clone(&signal);
    let reached = Arc::new(AtomicUsize::new(0));
    let reached_handler = Arc::clone(&reached);
    let mut app = Application::new("cancel", "1").unwrap();
    app.register_krnl(
        ServiceDefinition::new("first", "1").unwrap(),
        move |v: Data| {
            host_signal.store(true, Ordering::Release);
            Ok::<_, String>(v)
        },
    )
    .unwrap();
    app.register_krnl(
        ServiceDefinition::new("second", "1")
            .unwrap()
            .with_dependency("first"),
        move |v: Data| {
            reached_handler.fetch_add(1, Ordering::SeqCst);
            Ok::<_, String>(v)
        },
    )
    .unwrap();
    app.start().unwrap();
    let steps = Workflow {
        id: "cancel".into(),
        steps: vec![
            Step::new("one", "first", Input::Literal(Data::Integer(1))),
            Step::new("two", "second", Input::FromStep("one".into())).after("one"),
        ],
    };
    assert_eq!(
        app.execute_workflow(&steps, "early", &signal),
        Err(Error::Cancelled)
    );
    assert_eq!(reached.load(Ordering::SeqCst), 0);
}

struct DirtyStart {
    cleanup_calls: Arc<AtomicUsize>,
}
impl NativeService for DirtyStart {
    fn start(&mut self) -> Result<(), String> {
        Err("partial allocation before startup failed".into())
    }
    fn stop(&mut self) -> Result<(), String> {
        if self.cleanup_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Err("transient cleanup error".into())
        } else {
            Ok(())
        }
    }
    fn dispose(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn invoke(&mut self, value: Data) -> Result<Data, String> {
        Ok(value)
    }
}
#[test]
fn failed_start_and_failed_cleanup_retains_resource_and_running_dependencies() {
    let cleanup = Arc::new(AtomicUsize::new(0));
    let mut app = Application::new("recovery", "1").unwrap();
    app.register_krnl(
        ServiceDefinition::new("base", "1").unwrap(),
        |value: Data| Ok::<_, String>(value),
    )
    .unwrap();
    app.register(
        ServiceDefinition::new("failing", "1")
            .unwrap()
            .with_dependency("base"),
        DirtyStart {
            cleanup_calls: Arc::clone(&cleanup),
        },
    )
    .unwrap();
    assert!(matches!(
        app.start(),
        Err(Error::Service { id, operation: "start_rollback", .. }) if id == "failing"
    ));
    assert_eq!(cleanup.load(Ordering::SeqCst), 1);
    assert_eq!(app.phase(), Phase::Degraded);
    assert_eq!(app.state("base"), Ok(ServiceState::Running));
    assert_eq!(
        app.start(),
        Err(Error::Invalid("stop recovery required before restart"))
    );
    // Recovery retries failed service cleanup BEFORE stopping dependency.
    app.stop().unwrap();
    assert_eq!(cleanup.load(Ordering::SeqCst), 2);
    assert_eq!(app.state("base"), Ok(ServiceState::Stopped));
    app.dispose().unwrap();
    app.dispose().unwrap();
}
#[test]
fn missing_dependency_never_started_can_still_be_disposed() {
    let mut app = Application::new("invalid-graph", "1").unwrap();
    app.register(
        ServiceDefinition::new("orphan", "1")
            .unwrap()
            .with_dependency("never-registered"),
        Broken,
    )
    .unwrap();
    assert!(matches!(app.start(), Err(Error::Registry(_))));
    app.dispose().unwrap();
    assert_eq!(app.phase(), Phase::Disposed);
    app.dispose().unwrap();
}

struct FlakyDispose {
    dispose_calls: Arc<AtomicUsize>,
}
impl NativeService for FlakyDispose {
    fn start(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn dispose(&mut self) -> Result<(), String> {
        if self.dispose_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Err("temporary cleanup fault".into())
        } else {
            Ok(())
        }
    }
    fn invoke(&mut self, value: Data) -> Result<Data, String> {
        Ok(value)
    }
}
#[test]
fn partial_disposal_is_retryable_without_double_registry_transition() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut app = Application::new("cleanup", "1").unwrap();
    app.register(
        ServiceDefinition::new("a", "1").unwrap(),
        FlakyDispose {
            dispose_calls: Arc::clone(&calls),
        },
    )
    .unwrap();
    app.register_krnl(ServiceDefinition::new("z", "1").unwrap(), |v: Data| {
        Ok::<_, String>(v)
    })
    .unwrap();
    app.start().unwrap();
    assert!(matches!(
        app.dispose(),
        Err(Error::Service { id, operation: "dispose", .. }) if id == "a"
    ));
    assert_eq!(app.state("z"), Ok(ServiceState::Disposed));
    app.dispose().unwrap();
    app.dispose().unwrap();
    assert_eq!(app.phase(), Phase::Disposed);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
#[test]
fn optional_service_installation_requires_host_capabilities() {
    let mut app = Application::new("optional", "1").unwrap();
    let required = BTreeSet::from(["native-music".to_owned()]);
    assert_eq!(
        app.register_if_host(
            &required,
            ServiceDefinition::new("conditional", "1").unwrap(),
            Broken,
        ),
        Ok(false)
    );
    app.inject_host(Box::new(TestHost), required.clone())
        .unwrap();
    assert_eq!(
        app.register_if_host(
            &required,
            ServiceDefinition::new("conditional", "1")
                .unwrap()
                .with_capability("optional"),
            Broken,
        ),
        Ok(true)
    );
    assert_eq!(app.discover("optional"), vec!["conditional".to_owned()]);
}

#[test]
fn workflow_correlation_and_ui_results_do_not_escape_execution_epoch() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let mut app = Application::new("epoch", "1").unwrap();
    app.register_krnl(
        ServiceDefinition::new("service", "1").unwrap(),
        move |value: Data| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok::<_, String>(value)
        },
    )
    .unwrap();
    app.start().unwrap();
    let flow = Workflow {
        id: "stable".into(),
        steps: vec![Step::new(
            "one",
            "service",
            Input::Literal(Data::Integer(5)),
        )],
    };
    let cancelled = AtomicBool::new(false);
    assert_eq!(
        app.execute_workflow(&flow, "correlation", &cancelled)
            .unwrap()["one"],
        Data::Integer(5)
    );
    assert_eq!(
        app.execute_workflow(&flow, "correlation", &cancelled)
            .unwrap()["one"],
        Data::Integer(5)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    app.bind_widget(Widget::new("ui", Kind::Button, None), "service")
        .unwrap();
    assert_eq!(
        app.dispatch_widget("ui", Action::Activate, Data::Integer(6)),
        Ok(Data::Integer(6))
    );
    assert!(app.command_results.contains_key("ui"));
    app.stop().unwrap();
    assert!(!app.command_results.contains_key("ui"));
    app.start().unwrap();
    // The same correlation after stop/start must invoke the actual service.
    assert_eq!(
        app.execute_workflow(&flow, "correlation", &cancelled)
            .unwrap()["one"],
        Data::Integer(5)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    app.stop().unwrap();
    app.inject_host(Box::new(TestHost), BTreeSet::from(["clock".to_owned()]))
        .unwrap();
    app.start().unwrap();
    assert_eq!(
        app.execute_workflow(&flow, "correlation", &cancelled)
            .unwrap()["one"],
        Data::Integer(5)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    app.dispose().unwrap();
}
