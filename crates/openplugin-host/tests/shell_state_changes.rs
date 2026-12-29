//! `OP_CHANGE_STATE`: a plugin that reports a change of saved state other than a parameter
//! (`HostNotifier::state_changed`) is heard once, and not for what it reports while it is made,
//! prepared or given a state. The test plugin is
//! `openplugin-targets/tests/common/settings.rs`. A file of its own beside `shell_changes.rs`: the
//! parameter table read without an instance is one per process.

#[path = "../../openplugin-targets/tests/common/settings.rs"]
mod settings;

use std::sync::Arc;

use openplugin_core::foreign_state::ForeignStateKind;
use openplugin_core::SessionData;
use openplugin_host::shell::{self, CHANGE_STATE};
use openplugin_host::HostSession;
use settings::{Settings, Shared};

const FRAMES: usize = 64;

fn settings() -> (Arc<Shared>, HostSession) {
    let shared = Arc::new(Shared::default());
    let session = HostSession::new(Box::new(Settings(shared.clone())), 48_000.0, FRAMES, 2).unwrap();
    (shared, session)
}

#[test]
fn a_change_of_saved_state_is_reported_once_and_starting_up_is_none() {
    let (shared, session) = settings();
    session.set_session_data(SessionData::new());
    assert_eq!(session.take_changes(), 0, "creating and preparing a plugin changes no project");
    shared.set(3);
    shared.set(4);
    assert_eq!(session.take_changes(), CHANGE_STATE);
    assert_eq!(session.take_changes(), 0, "told once");
    assert!(session.prepare(96_000.0, FRAMES, 2));
    assert!(session.select_layout(0));
    assert_eq!(session.take_changes(), 0, "neither does another sample rate or layout");
}

#[test]
fn loading_a_state_is_no_change_and_hides_none() {
    let (_, saved) = settings();
    let bytes = saved.save_bytes().unwrap();
    let (shared, session) = settings();
    let loads: [&dyn Fn() -> bool; 2] = [&|| session.load_bytes(&bytes), &|| session.load_foreign(ForeignStateKind::AaxChunk, &[7])];
    for load in loads {
        assert!(load());
        assert_eq!(session.take_changes(), 0, "a load is no change of the project");
        shared.set(5);
        assert!(load());
        assert_eq!(session.take_changes(), CHANGE_STATE, "a change from before the load is still told");
    }
}

/// The path of the VST3 shell: the state goes in before the engine's one `prepare`, which loads it again.
#[test]
fn an_engine_prepared_after_its_state_reports_nothing() {
    let (_, saved) = settings();
    let bytes = saved.save_bytes().unwrap();
    unsafe {
        let instance = shell::create_unprepared::<Settings>(48_000.0, FRAMES as u32, 2);
        assert!(!instance.is_null());
        assert_eq!(shell::load_state(instance, bytes.as_ptr(), bytes.len() as u32), 1);
        assert_eq!(shell::prepare(instance), 1);
        assert_eq!(shell::take_changes(instance), 0);
        shell::destroy(instance);
    }
}
