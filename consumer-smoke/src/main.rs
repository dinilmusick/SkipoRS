use frnlrs::semantic::Data;
use kloksrs::registry::ServiceDefinition;
use skipo_rs::application::{Application, Input, Step, Workflow};
use std::sync::atomic::AtomicBool;
fn main() {
    let mut app = Application::new("standalone-consumer", "1").unwrap();
    app.register_krnl(
        ServiceDefinition::new("one", "1").unwrap(),
        |value: Data| match value {
            Data::Integer(v) => Ok(Data::Integer(v + 1)),
            _ => Err("integer required".to_owned()),
        },
    )
    .unwrap();
    app.register_krnl(
        ServiceDefinition::new("two", "1")
            .unwrap()
            .with_dependency("one"),
        |value: Data| match value {
            Data::Integer(v) => Ok(Data::Integer(v * 2)),
            _ => Err("integer required".to_owned()),
        },
    )
    .unwrap();
    app.start().unwrap();
    let flow = Workflow {
        id: "external".into(),
        steps: vec![
            Step::new("a", "one", Input::Literal(Data::Integer(20))),
            Step::new("b", "two", Input::FromStep("a".into())).after("a"),
        ],
    };
    assert_eq!(
        app.execute_workflow(&flow, "real", &AtomicBool::new(false))
            .unwrap()["b"],
        Data::Integer(42)
    );
    app.dispose().unwrap();
}
