//! `/l/chat/0/0?users=…` links: find the people, then open their 1:1 or a new chat draft.

use std::sync::Arc;

use gpui_kit::Context;
use store::{ChatRecord, MemberRecord};

use crate::app_state::{AppEvent, AppState, Selection};
use crate::backend::Engine;
use crate::data::{Person, existing_one_on_one};

#[derive(Debug, PartialEq)]
pub enum NewChatOutcome {
    OpenChat(String),
    Draft(Vec<MemberRecord>),
}

pub fn new_chat_outcome(
    chats: &[ChatRecord],
    me: Option<&Person>,
    people: Vec<MemberRecord>,
) -> NewChatOutcome {
    if let [person] = people.as_slice()
        && let Some(user_id) = person.user_id.as_deref()
        && let Some(chat) = existing_one_on_one(chats, me, user_id)
    {
        return NewChatOutcome::OpenChat(chat.id.clone());
    }
    NewChatOutcome::Draft(people)
}

pub fn missing_notice(missing: &[String]) -> String {
    format!("Could not find {}", missing.join(", "))
}

/// The directory person whose mail or sign-in name is each address; `None` when nobody has it or
/// the lookup failed.
async fn resolve_addresses(
    engine: Arc<Engine>,
    addresses: Vec<String>,
) -> Vec<(String, Option<MemberRecord>)> {
    let mut found = Vec::with_capacity(addresses.len());
    for address in addresses {
        let users = engine.search_people(&address).await.unwrap_or_default();
        let person = users
            .into_iter()
            .find(|user| {
                !user.id.is_empty()
                    && teams_core::native::user_has_address(
                        user.mail.as_deref(),
                        user.user_principal_name.as_deref(),
                        &address,
                    )
            })
            .map(|user| MemberRecord {
                display_name: user.display_name.unwrap_or_else(|| address.clone()),
                user_id: Some(user.id),
            });
        found.push((address, person));
    }
    found
}

impl AppState {
    /// A new-chat link can look up its people and find an existing 1:1 once the engine is there and
    /// the chat list is loaded (the same facts the start screen waits for).
    pub(crate) fn link_ready(&self) -> bool {
        self.mode.demo
            || (self.engine.is_some()
                && (self.last_sync.is_some() || !self.sidebar.chats.is_empty()))
    }

    /// Whether this start can ever look up a new-chat link's people. The work path does once it is
    /// signed in; personal Teams Free, a start that has no account yet and a personal account the
    /// work path refused never get the directory.
    pub(crate) fn can_find_people(&self) -> bool {
        self.mode.demo
            || (self.mode.context == app_base::account_context::TeamsContext::Work
                && self.personal_session.is_none()
                && !self.mode.needs_email_prompt
                && self.connection != crate::backend::ConnectionState::UnsupportedAccount)
    }

    /// A `users=` link: an entry with `@` is looked up in the directory, any other entry is a user
    /// id. Opens the 1:1 with a single known person, else a new chat draft; `message` only fills the
    /// composer.
    pub(crate) fn open_new_chat_link(
        &mut self,
        users: Vec<String>,
        topic: Option<String>,
        message: Option<String>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let addresses: Vec<String> = users
            .iter()
            .filter(|user| user.contains('@'))
            .cloned()
            .collect();
        if self.mode.demo {
            // The demo has no directory service: its people are looked up by address in the demo data.
            let names = crate::people::local_names(self);
            let found = addresses
                .into_iter()
                .map(|address| {
                    let person =
                        crate::demo::user_id_for_address(&address).map(|user_id| MemberRecord {
                            display_name: names
                                .get(user_id)
                                .cloned()
                                .unwrap_or_else(|| address.clone()),
                            user_id: Some(user_id.to_owned()),
                        });
                    (address, person)
                })
                .collect();
            self.finish_new_chat_link(users, found, topic, message, generation, cx);
            return;
        }
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let found = match engine {
                Some(engine) if !addresses.is_empty() => {
                    app_base::runtime::spawn(resolve_addresses(engine, addresses))
                        .await
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            };
            this.update(cx, |state, cx| {
                state.finish_new_chat_link(users, found, topic, message, generation, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_new_chat_link(
        &mut self,
        users: Vec<String>,
        found: Vec<(String, Option<MemberRecord>)>,
        topic: Option<String>,
        message: Option<String>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if generation != self.link_generation {
            return;
        }
        let names = crate::people::local_names(self);
        let mut people = Vec::new();
        let mut missing = Vec::new();
        for entry in users {
            let person = if entry.contains('@') {
                found
                    .iter()
                    .find(|(address, _)| *address == entry)
                    .and_then(|(_, person)| person.clone())
            } else {
                Some(MemberRecord {
                    display_name: names.get(&entry).cloned().unwrap_or_else(|| entry.clone()),
                    user_id: Some(entry.clone()),
                })
            };
            match person {
                Some(person) => people.push(person),
                None => missing.push(entry),
            }
        }
        if !missing.is_empty() {
            self.raise_notice(missing_notice(&missing), None, cx);
        }
        if people.is_empty() {
            return;
        }
        self.pending_composer_text = message;
        match new_chat_outcome(&self.sidebar.chats, self.directory.me.as_ref(), people) {
            NewChatOutcome::OpenChat(chat_id) => {
                self.new_chat_topic = None;
                let selection = Selection::Chat(chat_id);
                // `select` stays silent for the chat that is already open; the view still has to
                // be told, or it never takes the text.
                let already_open = !self.new_chat && self.selection.as_ref() == Some(&selection);
                self.show_selection(selection, cx);
                if already_open {
                    cx.emit(AppEvent::Selection);
                    cx.notify();
                }
            }
            NewChatOutcome::Draft(people) => {
                self.new_chat_topic = topic;
                self.new_chat_people = people;
                self.open_new_chat_draft(cx);
            }
        }
        // The view takes both fields while it handles the selection event, which is delivered
        // before this runs. Whatever is left (no view took it, a pinned view ignored it) must not
        // land in the next chat the user opens.
        cx.spawn(async move |this, cx| {
            this.update(cx, |state, _| {
                state.pending_composer_text = None;
                state.new_chat_topic = None;
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use gpui_kit::{AppContext as _, TestAppContext};
    use store::Store;

    use super::*;
    use crate::app_state::Mode;
    use teams_core::TeamsLink;

    fn me() -> Person {
        Person {
            user_id: "me".into(),
            display_name: "Me".into(),
        }
    }

    fn member(id: &str, name: &str) -> MemberRecord {
        MemberRecord {
            user_id: Some(id.into()),
            display_name: name.into(),
        }
    }

    fn one_on_one(id: &str, with: &str) -> ChatRecord {
        ChatRecord {
            id: id.into(),
            kind: "oneOnOne".into(),
            members: vec![member("me", "Me"), member(with, "Ann")],
            ..Default::default()
        }
    }

    #[test]
    fn one_person_with_a_chat_opens_that_chat() {
        let chats = [one_on_one("19:ann", "ann")];
        assert_eq!(
            new_chat_outcome(&chats, Some(&me()), vec![member("ann", "Ann")]),
            NewChatOutcome::OpenChat("19:ann".into())
        );
    }

    #[test]
    fn a_new_person_or_a_group_opens_a_draft() {
        let chats = [one_on_one("19:ann", "ann")];
        let bob = vec![member("bob", "Bob")];
        assert_eq!(
            new_chat_outcome(&chats, Some(&me()), bob.clone()),
            NewChatOutcome::Draft(bob)
        );
        let group = vec![member("ann", "Ann"), member("bob", "Bob")];
        assert_eq!(
            new_chat_outcome(&chats, Some(&me()), group.clone()),
            NewChatOutcome::Draft(group)
        );
    }

    #[test]
    fn the_notice_lists_who_was_not_found() {
        assert_eq!(
            missing_notice(&["ann@contoso.com".into(), "bob@contoso.com".into()]),
            "Could not find ann@contoso.com, bob@contoso.com"
        );
    }

    #[gpui_kit::test]
    fn a_link_to_the_open_chat_delivers_its_text_and_leaves_none_behind(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        // Stands in for the conversation view: takes the text on every selection event.
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let seen = delivered.clone();
        cx.update(|cx| {
            cx.subscribe(&app, move |app, event: &AppEvent, cx| {
                if matches!(event, AppEvent::Selection) {
                    let text = app.update(cx, |state, _| state.pending_composer_text.take());
                    seen.lock().unwrap().push(text);
                }
            })
            .detach();
            app.update(cx, |state, cx| {
                state.directory.me = Some(me());
                state.sidebar.chats =
                    vec![one_on_one("19:ann", "ann"), one_on_one("19:bob", "bob")];
                state.select(Selection::Chat("19:ann".into()), cx);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.finish_new_chat_link(
                    vec!["ann".into()],
                    Vec::new(),
                    None,
                    Some("hello".into()),
                    state.link_generation,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        assert_eq!(
            delivered.lock().unwrap().last(),
            Some(&Some("hello".to_owned()))
        );
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert_eq!(state.pending_composer_text, None);
                state.select(Selection::Chat("19:bob".into()), cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(delivered.lock().unwrap().last(), Some(&None));
    }

    #[gpui_kit::test]
    fn text_nobody_took_does_not_reach_the_next_chat(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.directory.me = Some(me());
                state.sidebar.chats =
                    vec![one_on_one("19:ann", "ann"), one_on_one("19:bob", "bob")];
                state.select(Selection::Chat("19:ann".into()), cx);
                state.finish_new_chat_link(
                    vec!["ann".into()],
                    Vec::new(),
                    None,
                    Some("hello".into()),
                    state.link_generation,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.select(Selection::Chat("19:bob".into()), cx);
                assert_eq!(state.pending_composer_text, None);
            })
        });
    }

    const NEW_CHAT_LINK: &str = "https://teams.microsoft.com/l/chat/0/0?users=bob";
    const MESSAGE_LINK: &str = "msteams:/l/message/19%3Aa%40thread.v2/1791368000000";

    #[gpui_kit::test]
    fn a_new_chat_link_is_accepted_and_replaces_a_pending_message_link(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(state.open_teams_link(MESSAGE_LINK, cx));
                assert!(state.pending_link.is_some());
                assert!(state.open_teams_link(NEW_CHAT_LINK, cx));
                let pending = state.pending_link.as_ref().unwrap();
                assert!(matches!(pending.target, TeamsLink::NewChat { .. }));
            })
        });
    }

    #[gpui_kit::test]
    fn a_new_chat_link_overtaken_by_a_newer_link_changes_nothing(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.directory.me = Some(me());
                state.sidebar.chats =
                    vec![one_on_one("19:ann", "ann"), one_on_one("19:bob", "bob")];
                state.select(Selection::Chat("19:ann".into()), cx);
                let stale = state.link_generation;
                assert!(state.open_teams_link(MESSAGE_LINK, cx));
                state.finish_new_chat_link(
                    vec!["bob".into(), "nobody@contoso.com".into()],
                    vec![("nobody@contoso.com".into(), None)],
                    Some("Topic".into()),
                    Some("hello".into()),
                    stale,
                    cx,
                );
                assert_eq!(state.selection, Some(Selection::Chat("19:ann".into())));
                assert_eq!(state.pending_composer_text, None);
                assert_eq!(state.new_chat_topic, None);
                assert!(!state.new_chat);
                assert!(state.notice.is_none());
            })
        });
    }

    #[gpui_kit::test]
    fn a_new_chat_link_waits_until_the_app_is_ready(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(state.open_teams_link(NEW_CHAT_LINK, cx));
                assert!(state.pending_link.is_some());
                assert!(state.notice.is_none());
                assert_eq!(state.pending_link_to_keep(), Some(NEW_CHAT_LINK));
                // Still not ready: another sidebar update leaves it waiting.
                state.open_pending_link(cx);
                assert!(state.pending_link.is_some());
            })
        });
    }

    #[gpui_kit::test]
    fn a_waiting_new_chat_link_resolves_once_ready(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.directory.me = Some(me());
                assert!(state.open_teams_link(NEW_CHAT_LINK, cx));
                assert!(state.pending_link.is_some());
                state.sidebar.chats = vec![one_on_one("19:bob", "bob")];
                state.mode.demo = true;
                state.open_pending_link(cx);
                assert!(state.pending_link.is_none());
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = app.read(cx);
            assert_eq!(state.selection, Some(Selection::Chat("19:bob".into())));
            assert!(state.notice.is_none());
        });
    }

    #[gpui_kit::test]
    fn a_new_chat_link_that_never_gets_ready_is_dropped_with_a_notice(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| app.update(cx, |state, cx| state.open_teams_link(NEW_CHAT_LINK, cx)));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(61));
        cx.run_until_parked();
        cx.update(|cx| {
            let state = app.read(cx);
            assert!(state.pending_link.is_none());
            assert_eq!(
                state.notice.as_ref().map(|notice| notice.text.as_str()),
                Some("Could not open that new chat link")
            );
        });
    }

    #[gpui_kit::test]
    fn a_chat_the_user_opens_cancels_a_waiting_message_link(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.sidebar.chats = vec![one_on_one("19:ann", "ann")];
                assert!(state.open_teams_link(MESSAGE_LINK, cx));
                state.select(Selection::Chat("19:ann".into()), cx);
                // The link's chat syncs only now.
                state.sidebar.chats.push(ChatRecord {
                    id: "19:a@thread.v2".into(),
                    kind: "group".into(),
                    ..Default::default()
                });
                state.open_pending_link(cx);
                assert_eq!(state.selection, Some(Selection::Chat("19:ann".into())));
                assert_eq!(state.pending_jump, None);
                assert!(state.pending_link.is_none());
            })
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(61));
        cx.run_until_parked();
        assert!(cx.update(|cx| app.read(cx).notice.is_none()));
    }

    #[gpui_kit::test]
    fn the_user_moving_on_cancels_a_new_chat_link_still_looking_up_people(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.directory.me = Some(me());
                state.sidebar.chats =
                    vec![one_on_one("19:ann", "ann"), one_on_one("19:bob", "bob")];
                // The lookup of a new-chat link is under way when the user picks a chat.
                assert!(state.open_teams_link(NEW_CHAT_LINK, cx));
                let generation = state.link_generation;
                state.pending_link = None;
                state.select(Selection::Chat("19:ann".into()), cx);
                state.finish_new_chat_link(
                    vec!["bob".into()],
                    Vec::new(),
                    None,
                    Some("hello".into()),
                    generation,
                    cx,
                );
                assert_eq!(state.selection, Some(Selection::Chat("19:ann".into())));
                assert_eq!(state.pending_composer_text, None);
                // The same when the user starts a new chat of their own.
                assert!(state.open_teams_link(NEW_CHAT_LINK, cx));
                let generation = state.link_generation;
                state.pending_link = None;
                state.start_new_chat(cx);
                state.finish_new_chat_link(
                    vec!["bob".into(), "carol".into()],
                    Vec::new(),
                    None,
                    Some("hello".into()),
                    generation,
                    cx,
                );
                assert!(state.new_chat);
                assert!(state.new_chat_people.is_empty());
                assert_eq!(state.pending_composer_text, None);
            })
        });
    }

    #[gpui_kit::test]
    fn a_new_chat_link_goes_to_the_browser_where_nobody_can_be_looked_up(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let personal = Mode {
            context: app_base::account_context::TeamsContext::Personal,
            ..Mode::default()
        };
        let no_account = Mode {
            needs_email_prompt: true,
            ..Mode::default()
        };
        for mode in [personal, no_account] {
            let store = Arc::new(Store::open_in_memory().unwrap());
            let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), mode)));
            cx.update(|cx| {
                app.update(cx, |state, cx| {
                    assert!(!state.open_teams_link(NEW_CHAT_LINK, cx), "{mode:?}");
                    assert!(state.pending_link.is_none());
                    // Links to a chat or a message still open in the app.
                    assert!(state.open_teams_link(MESSAGE_LINK, cx));
                })
            });
        }
    }

    const DEMO_NEW_CHAT_LINK: &str =
        "https://teams.microsoft.com/l/chat/0/0?users=jonas.ortega@example.com&message=Hello";

    #[gpui_kit::test]
    fn the_demo_new_chat_link_opens_the_chat_with_its_colleague(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        crate::demo::seed(&store);
        let mode = Mode {
            demo: true,
            ..Mode::default()
        };
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), mode)));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let seen = delivered.clone();
        cx.update(|cx| {
            cx.subscribe(&app, move |app, event: &AppEvent, cx| {
                if matches!(event, AppEvent::Selection) {
                    let text = app.update(cx, |state, _| state.pending_composer_text.take());
                    seen.lock().unwrap().push(text);
                }
            })
            .detach();
            app.update(cx, |state, cx| {
                state.directory.me = Some(Person {
                    user_id: crate::demo::DEMO_USER_ID.into(),
                    display_name: "Me".into(),
                });
                state.sidebar.chats = store.recent_chats(200).unwrap();
                assert!(state.open_teams_link(DEMO_NEW_CHAT_LINK, cx));
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = app.read(cx);
            assert_eq!(
                state.selection,
                Some(Selection::Chat("demo-chat-jonas".into()))
            );
            assert!(state.notice.is_none());
            assert!(state.pending_link.is_none());
        });
        assert_eq!(
            delivered.lock().unwrap().last(),
            Some(&Some("Hello".to_owned()))
        );
    }
}
