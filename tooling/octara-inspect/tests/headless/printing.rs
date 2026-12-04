use super::*;
use octara_core::model::ask::{PrintDocument, PrintOutcome};
use std::sync::{Arc, Mutex};

#[test]
fn mock_print_delivers_the_typed_outcome_to_the_requesting_window() {
    let result = Arc::new(Mutex::new(None));
    let reported = result.clone();
    let mut driver = driver();
    let window = driver
        .app_mut()
        .open_window(options(), move |_| {
            let reported = reported.clone();
            hstack().width(100).height(40).test_id("print").child(text("Print")).on_tap(move |w| {
                let reported = reported.clone();
                w.print(PrintDocument::new("Report", "Private document"), move |_, outcome| {
                    *reported.lock().unwrap() = Some(outcome);
                });
            })
        })
        .unwrap();
    let button = target(&driver, window, "print");
    let receipt = run(
        &mut driver,
        window,
        AgentCommand::Act { target: button, action: AgentAction::Tap { pos: Point::new(20.0, 20.0), modifiers: Default::default() } },
    );
    assert!(receipt.ok, "{receipt:?}");
    let (id, document) = driver
        .take_host_commands()
        .into_iter()
        .find_map(|command| match command {
            HostCommand::Service { window: owner, id, request: ServiceRequest::Print { document } } if owner == window => {
                Some((id, document))
            }
            _ => None,
        })
        .expect("submitted print job");
    assert_eq!(document, PrintDocument::new("Report", "Private document"));
    assert!(!format!("{document:?}").contains("Private document"));
    assert_eq!(*result.lock().unwrap(), None);
    driver.complete_print(window, id, Ok(PrintOutcome::Submitted)).unwrap();
    assert_eq!(*result.lock().unwrap(), Some(Ok(PrintOutcome::Submitted)));
}
