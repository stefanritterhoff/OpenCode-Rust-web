//! Native tests for the in-memory engine. These run on the host target
//! (not wasm) to verify engine logic before browser testing.

#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use oc_wasm::engine::{Clock, Engine, EngineEvent};

    fn test_clock() -> Clock {
        Clock(|| 1_000_000)
    }

    #[test]
    fn create_and_list_sessions() {
        let engine = Engine::with_clock(test_clock());
        let s1 = engine.create_session(Some("First".to_owned()));
        let s2 = engine.create_session(Some("Second".to_owned()));

        let sessions = engine.list_sessions();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].title, "First");
        assert_eq!(sessions[1].title, "Second");
        assert_eq!(s1.created, 1_000_000);
        assert_ne!(s1.id, s2.id);
    }

    #[test]
    fn get_and_delete_session() {
        let engine = Engine::with_clock(test_clock());
        let session = engine.create_session(None);

        assert!(engine.get_session(&session.id).is_some());
        assert!(engine.delete_session(&session.id));
        assert!(engine.get_session(&session.id).is_none());
        assert!(!engine.delete_session(&session.id));
    }

    #[test]
    fn add_and_list_messages() {
        let engine = Engine::with_clock(test_clock());
        let session = engine.create_session(None);

        engine.add_message(&session.id, "user", "hello");
        engine.add_message(&session.id, "assistant", "hi there");

        let messages = engine.list_messages(&session.id);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content, "hello");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "hi there");
    }

    #[test]
    fn messages_are_isolated_per_session() {
        let engine = Engine::with_clock(test_clock());
        let s1 = engine.create_session(None);
        let s2 = engine.create_session(None);

        engine.add_message(&s1.id, "user", "session 1 message");
        engine.add_message(&s2.id, "user", "session 2 message");

        assert_eq!(engine.list_messages(&s1.id).len(), 1);
        assert_eq!(engine.list_messages(&s2.id).len(), 1);
        assert_eq!(engine.list_messages(&s1.id)[0].content, "session 1 message");
    }

    #[test]
    fn event_bus_emits_session_created() {
        let engine = Engine::with_clock(test_clock());
        let mut rx = engine.subscribe();

        let session = engine.create_session(Some("Test".to_owned()));

        let event = rx.try_recv().expect("should have an event");
        match event {
            EngineEvent::SessionCreated { session: s } => {
                assert_eq!(s.id, session.id);
                assert_eq!(s.title, "Test");
            }
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    #[test]
    fn event_bus_emits_message_added() {
        let engine = Engine::with_clock(test_clock());
        let session = engine.create_session(None);
        let mut rx = engine.subscribe();

        // Drain the session_created event first.
        let _ = rx.try_recv();

        let msg = engine
            .add_message(&session.id, "user", "hello")
            .expect("message");

        let event = rx.try_recv().expect("should have an event");
        match event {
            EngineEvent::MessageAdded { message } => {
                assert_eq!(message.id, msg.id);
                assert_eq!(message.content, "hello");
            }
            other => panic!("expected MessageAdded, got {other:?}"),
        }
    }

    #[test]
    fn event_bus_emits_session_deleted() {
        let engine = Engine::with_clock(test_clock());
        let session = engine.create_session(None);
        let mut rx = engine.subscribe();
        let _ = rx.try_recv(); // drain session_created

        engine.delete_session(&session.id);

        let event = rx.try_recv().expect("should have an event");
        match event {
            EngineEvent::SessionDeleted { session_id } => {
                assert_eq!(session_id, session.id);
            }
            other => panic!("expected SessionDeleted, got {other:?}"),
        }
    }

    #[test]
    fn append_delta_creates_and_updates_message() {
        let engine = Engine::with_clock(test_clock());
        let session = engine.create_session(None);

        engine.append_delta(&session.id, "msg-1", "Hello");
        engine.append_delta(&session.id, "msg-1", ", world");

        let messages = engine.list_messages(&session.id);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "Hello, world");
        assert_eq!(messages[0].role, "assistant");
    }

    #[test]
    fn deleting_session_removes_its_messages() {
        let engine = Engine::with_clock(test_clock());
        let session = engine.create_session(None);
        engine.add_message(&session.id, "user", "hello");

        engine.delete_session(&session.id);

        assert!(engine.list_messages(&session.id).is_empty());
    }

    #[test]
    fn session_updated_timestamp_changes_on_message() {
        let engine = Engine::with_clock(Clock(|| 2_000_000));
        let session = engine.create_session(None);
        assert_eq!(session.updated, 2_000_000);

        let engine2 = Engine::with_clock(Clock(|| 3_000_000));
        let s2 = engine2.create_session(None);
        engine2.add_message(&s2.id, "user", "hello");
        let updated = engine2.get_session(&s2.id).expect("session");
        assert_eq!(updated.updated, 3_000_000);
    }
}
