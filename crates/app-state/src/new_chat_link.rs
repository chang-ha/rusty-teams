//! `/l/chat/0/0?users=…` links: find the people, then open their 1:1 or a new chat draft.

use std::collections::HashSet;

use gpui_kit::Context;
use store::{ChatRecord, MemberRecord};

use crate::app_state::{AppEvent, AppState, Selection};
use crate::data::{Person, existing_one_on_one};

/// People a link adds at most; the rest of a longer `users=` list is left out.
const LINK_PEOPLE_LIMIT: usize = 250;

#[derive(Debug, PartialEq)]
pub enum NewChatOutcome {
    OpenChat(String),
    Draft(Vec<MemberRecord>),
}

/// A link that named one person opens their 1:1 when there is one; any other link opens a draft,
/// even when only one of the people it named was found.
pub fn new_chat_outcome(
    chats: &[ChatRecord],
    me: Option<&Person>,
    people: Vec<MemberRecord>,
    named: usize,
) -> NewChatOutcome {
    if named == 1
        && let [person] = people.as_slice()
        && let Some(user_id) = person.user_id.as_deref()
        && let Some(chat) = existing_one_on_one(chats, me, user_id)
    {
        return NewChatOutcome::OpenChat(chat.id.clone());
    }
    NewChatOutcome::Draft(people)
}

/// What a link's people come to: who was not found, and whether the list was too long.
pub fn link_notice(missing: &[String], capped: bool) -> Option<String> {
    let capped = capped.then(|| format!("Only the first {LINK_PEOPLE_LIMIT} people were added"));
    match (missing.is_empty(), capped) {
        (true, capped) => capped,
        (false, None) => Some(format!("Could not find {}", missing.join(", "))),
        (false, Some(capped)) => Some(format!("Could not find {}. {capped}", missing.join(", "))),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum LinkEntry {
    /// Lowercase, as the directory cache keys it.
    Address(String),
    UserId(String),
}

#[derive(Debug, Default, PartialEq)]
struct LinkPeople {
    entries: Vec<LinkEntry>,
    /// Entries that are neither a mail address nor a Teams user id.
    unreadable: Vec<String>,
    capped: bool,
}

impl LinkPeople {
    /// How many people the link named, the user and repeats left out.
    fn named(&self) -> usize {
        self.entries.len() + self.unreadable.len()
    }

    fn addresses(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                LinkEntry::Address(address) => Some(address.clone()),
                LinkEntry::UserId(_) => None,
            })
            .collect()
    }
}

/// The `users=` entries worth looking up: each mail address and Teams user id once, not the user
/// themself, at most `LINK_PEOPLE_LIMIT` of them.
fn link_people(users: &[String], me: Option<&str>, own_email: &str) -> LinkPeople {
    let me = me.map(|me| me.strip_prefix(ORGID_PREFIX).unwrap_or(me));
    let own_email = own_email.trim();
    let mut people = LinkPeople::default();
    let mut seen = HashSet::new();
    for user in users {
        let user = user.trim();
        let (entry, is_me) = if user.contains('@') {
            let is_me = !own_email.is_empty() && user.eq_ignore_ascii_case(own_email);
            (LinkEntry::Address(user.to_lowercase()), is_me)
        } else if let Some(user_id) = teams_user_id(user) {
            let is_me = me.is_some_and(|me| me.eq_ignore_ascii_case(&user_id));
            (LinkEntry::UserId(user_id), is_me)
        } else {
            if !user.is_empty() {
                people.unreadable.push(user.to_owned());
            }
            continue;
        };
        let key = match &entry {
            LinkEntry::Address(address) => address.clone(),
            LinkEntry::UserId(user_id) => user_id.to_lowercase(),
        };
        if is_me || !seen.insert(key) {
            continue;
        }
        if people.entries.len() == LINK_PEOPLE_LIMIT {
            people.capped = true;
            continue;
        }
        people.entries.push(entry);
    }
    people
}

const ORGID_PREFIX: &str = "8:orgid:";

/// A person's user id from `8:orgid:<guid>` or a bare GUID; a bot's `28:<…>` id as it is.
fn teams_user_id(entry: &str) -> Option<String> {
    if let Some(bot) = entry.strip_prefix("28:") {
        return (!bot.is_empty()).then(|| entry.to_owned());
    }
    let guid = entry.strip_prefix(ORGID_PREFIX).unwrap_or(entry);
    is_guid(guid).then(|| guid.to_owned())
}

fn is_guid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, length)| {
            part.len() == length && part.chars().all(|c| c.is_ascii_hexdigit())
        })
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

    fn link_people(&self, users: &[String]) -> LinkPeople {
        let me = self.directory.me.as_ref().map(|me| me.user_id.as_str());
        link_people(users, me, &self.own_email)
    }

    /// A `users=` link: a mail address is looked up in the directory (an address looked up before
    /// comes from its cache), a Teams user id is taken as it is, anything else is not found. Opens
    /// the 1:1 with a single known person, else a new chat draft; `message` only fills the composer.
    pub(crate) fn open_new_chat_link(
        &mut self,
        users: Vec<String>,
        topic: Option<String>,
        message: Option<String>,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let addresses = self.link_people(&users).addresses();
        let names = crate::people::local_names(self);
        let person = |address: &str, user_id: &str| MemberRecord {
            display_name: names
                .get(user_id)
                .cloned()
                .unwrap_or_else(|| address.to_owned()),
            user_id: Some(user_id.to_owned()),
        };
        if self.mode.demo {
            // The demo has no directory service: its people are looked up by address in the demo data.
            let found = addresses
                .into_iter()
                .map(|address| {
                    let found = crate::demo::user_id_for_address(&address)
                        .map(|user_id| person(&address, user_id));
                    (address, found)
                })
                .collect();
            self.finish_new_chat_link(users, found, topic, message, generation, cx);
            return;
        }
        self.link_lookup = Some(generation);
        let mut found = Vec::new();
        let mut uncached = Vec::new();
        for address in addresses {
            match self.directory.user_id_for_address(&address) {
                Some(user_id) => {
                    let known = person(&address, user_id);
                    found.push((address, Some(known)));
                }
                None => uncached.push(address),
            }
        }
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let looked_up = match engine {
                Some(engine) if !uncached.is_empty() => {
                    app_base::runtime::spawn(crate::app_state::find_addresses(engine, uncached))
                        .await
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            };
            this.update(cx, |state, cx| {
                state.remember_addresses(&looked_up, cx);
                found.extend(looked_up.into_iter().map(|(address, person)| {
                    let person = person.map(|person| MemberRecord {
                        display_name: person.display_name.unwrap_or_else(|| address.clone()),
                        user_id: Some(person.user_id),
                    });
                    (address, person)
                }));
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
        if self.link_lookup == Some(generation) {
            self.link_lookup = None;
        }
        if generation != self.link_generation {
            return;
        }
        let wanted = self.link_people(&users);
        let named = wanted.named();
        let me = self.directory.me.as_ref().map(|me| me.user_id.clone());
        let names = crate::people::local_names(self);
        let mut people: Vec<MemberRecord> = Vec::new();
        let mut missing = wanted.unreadable;
        for entry in wanted.entries {
            let (label, person) = match entry {
                LinkEntry::Address(address) => {
                    let person = found
                        .iter()
                        .find(|(found, _)| found.eq_ignore_ascii_case(&address))
                        .and_then(|(_, person)| person.clone());
                    (address, person)
                }
                LinkEntry::UserId(user_id) => {
                    let person = MemberRecord {
                        display_name: names
                            .get(&user_id)
                            .cloned()
                            .unwrap_or_else(|| user_id.clone()),
                        user_id: Some(user_id.clone()),
                    };
                    (user_id, Some(person))
                }
            };
            let Some(person) = person else {
                missing.push(label);
                continue;
            };
            // An address can turn out to be the user, or someone the link also named by id.
            let repeated = people.iter().any(|known| known.user_id == person.user_id);
            if person.user_id == me || repeated {
                continue;
            }
            people.push(person);
        }
        if let Some(notice) = link_notice(&missing, wanted.capped) {
            self.raise_notice(notice, None, cx);
        }
        if people.is_empty() {
            return;
        }
        self.pending_composer_text = message;
        let outcome = new_chat_outcome(
            &self.sidebar.chats,
            self.directory.me.as_ref(),
            people,
            named,
        );
        match outcome {
            NewChatOutcome::OpenChat(chat_id) => {
                self.new_chat_topic = None;
                let selection = Selection::Chat(chat_id);
                // `select` stays silent for the chat that is already open; the view still has to
                // be told when there is text, or it never takes it. Without text the open chat
                // stays as it is: telling the view would reset its scroll and reply and refetch.
                let already_open = !self.new_chat && self.selection.as_ref() == Some(&selection);
                self.show_selection(selection, cx);
                if already_open && self.pending_composer_text.is_some() {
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
    use std::sync::{Arc, Mutex};

    use gpui_kit::{AppContext as _, TestAppContext};
    use store::Store;

    use super::*;
    use crate::app_state::Mode;
    use teams_core::TeamsLink;

    const ME: &str = "00000000-0000-0000-0000-0000000000e1";
    const ANN: &str = "00000000-0000-0000-0000-0000000000a1";
    const BOB: &str = "00000000-0000-0000-0000-0000000000b2";
    const CAROL: &str = "00000000-0000-0000-0000-0000000000c3";

    fn me() -> Person {
        Person {
            user_id: ME.into(),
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
            members: vec![member(ME, "Me"), member(with, "Ann")],
            ..Default::default()
        }
    }

    #[test]
    fn one_person_with_a_chat_opens_that_chat() {
        let chats = [one_on_one("19:ann", ANN)];
        assert_eq!(
            new_chat_outcome(&chats, Some(&me()), vec![member(ANN, "Ann")], 1),
            NewChatOutcome::OpenChat("19:ann".into())
        );
    }

    #[test]
    fn a_new_person_or_a_group_opens_a_draft() {
        let chats = [one_on_one("19:ann", ANN)];
        let bob = vec![member(BOB, "Bob")];
        assert_eq!(
            new_chat_outcome(&chats, Some(&me()), bob.clone(), 1),
            NewChatOutcome::Draft(bob)
        );
        let group = vec![member(ANN, "Ann"), member(BOB, "Bob")];
        assert_eq!(
            new_chat_outcome(&chats, Some(&me()), group.clone(), 2),
            NewChatOutcome::Draft(group)
        );
    }

    #[test]
    fn the_notice_lists_who_was_not_found() {
        assert_eq!(
            link_notice(&["ann@contoso.com".into(), "bob@contoso.com".into()], false).as_deref(),
            Some("Could not find ann@contoso.com, bob@contoso.com")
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
                state.sidebar.chats = vec![one_on_one("19:ann", ANN), one_on_one("19:bob", BOB)];
                state.select(Selection::Chat("19:ann".into()), cx);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.finish_new_chat_link(
                    vec![ANN.into()],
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
                state.sidebar.chats = vec![one_on_one("19:ann", ANN), one_on_one("19:bob", BOB)];
                state.select(Selection::Chat("19:ann".into()), cx);
                state.finish_new_chat_link(
                    vec![ANN.into()],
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

    const NEW_CHAT_LINK: &str =
        "https://teams.microsoft.com/l/chat/0/0?users=00000000-0000-0000-0000-0000000000b2";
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
                state.sidebar.chats = vec![one_on_one("19:ann", ANN), one_on_one("19:bob", BOB)];
                state.select(Selection::Chat("19:ann".into()), cx);
                let stale = state.link_generation;
                assert!(state.open_teams_link(MESSAGE_LINK, cx));
                state.finish_new_chat_link(
                    vec![BOB.into(), "nobody@contoso.com".into()],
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
                state.sidebar.chats = vec![one_on_one("19:bob", BOB)];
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
                state.sidebar.chats = vec![one_on_one("19:ann", ANN)];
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
        // The lookup of a new-chat link is under way when the user picks a chat, or starts a new
        // chat of their own.
        let lookup = |state: &mut AppState, users: Vec<String>, cx: &mut Context<AppState>| {
            assert!(state.open_teams_link(NEW_CHAT_LINK, cx));
            let pending = state.pending_link.take().unwrap();
            state.open_new_chat_link(users, None, Some("hello".into()), pending.generation, cx);
        };
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.directory.me = Some(me());
                state.sidebar.chats = vec![one_on_one("19:ann", ANN), one_on_one("19:bob", BOB)];
                lookup(state, vec![BOB.into()], cx);
                state.select(Selection::Chat("19:ann".into()), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert_eq!(state.selection, Some(Selection::Chat("19:ann".into())));
                assert_eq!(state.pending_composer_text, None);
                lookup(state, vec![BOB.into(), CAROL.into()], cx);
                state.start_new_chat(cx);
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = app.read(cx);
            assert!(state.new_chat);
            assert!(state.new_chat_people.is_empty());
            assert_eq!(state.pending_composer_text, None);
        });
    }

    #[gpui_kit::test]
    fn the_user_opening_a_chat_with_no_link_on_its_way_leaves_the_link_count(
        cx: &mut TestAppContext,
    ) {
        let app = link_state(cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                let generation = state.link_generation;
                state.select(Selection::Chat("19:ann".into()), cx);
                state.start_new_chat(cx);
                assert_eq!(state.link_generation, generation);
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

    fn people_ids(state: &AppState) -> Vec<&str> {
        state
            .new_chat_people
            .iter()
            .filter_map(|person| person.user_id.as_deref())
            .collect()
    }

    #[gpui_kit::test]
    fn a_link_without_text_to_the_open_chat_leaves_the_chat_as_it_is(cx: &mut TestAppContext) {
        let app = link_state(cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.select(Selection::Chat("19:ann".into()), cx)
            })
        });
        cx.run_until_parked();
        let selections = Arc::new(Mutex::new(0));
        let seen = selections.clone();
        cx.update(|cx| {
            cx.subscribe(&app, move |_, event: &AppEvent, _| {
                if matches!(event, AppEvent::Selection) {
                    *seen.lock().unwrap() += 1;
                }
            })
            .detach();
            app.update(cx, |state, cx| {
                state.finish_new_chat_link(
                    vec![ANN.into()],
                    Vec::new(),
                    None,
                    None,
                    state.link_generation,
                    cx,
                )
            });
        });
        cx.run_until_parked();
        assert_eq!(*selections.lock().unwrap(), 0);
    }

    #[gpui_kit::test]
    fn the_timer_of_an_older_link_leaves_a_newer_one_waiting(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(state.open_teams_link(MESSAGE_LINK, cx));
                // A newer link that started at the same instant, without a timer of its own yet.
                let mut newer = state.pending_link.clone().unwrap();
                state.link_generation += 1;
                newer.generation = state.link_generation;
                state.pending_link = Some(newer);
            })
        });
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(61));
        cx.run_until_parked();
        cx.update(|cx| {
            let state = app.read(cx);
            assert!(state.pending_link.is_some());
            assert!(state.notice.is_none());
        });
    }

    fn link_state(cx: &mut TestAppContext) -> gpui_kit::Entity<AppState> {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), Mode::default())));
        cx.update(|cx| {
            app.update(cx, |state, _| {
                state.directory.me = Some(me());
                state.own_email = "me@contoso.com".into();
                state.sidebar.chats = vec![one_on_one("19:ann", ANN), one_on_one("19:bob", BOB)];
            })
        });
        app
    }

    #[gpui_kit::test]
    fn a_link_leaves_out_the_user_repeats_and_entries_that_name_nobody(cx: &mut TestAppContext) {
        let app = link_state(cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.finish_new_chat_link(
                    vec![
                        ME.into(),
                        "Me@Contoso.com".into(),
                        "Carol@Contoso.com".into(),
                        "carol@contoso.com".into(),
                        "not a person".into(),
                        BOB.into(),
                        format!("8:orgid:{}", BOB.to_uppercase()),
                        "self@contoso.com".into(),
                    ],
                    vec![
                        ("carol@contoso.com".into(), Some(member(CAROL, "Carol"))),
                        ("self@contoso.com".into(), Some(member(ME, "Me"))),
                    ],
                    None,
                    None,
                    state.link_generation,
                    cx,
                );
                assert!(state.new_chat);
                assert_eq!(people_ids(state), [CAROL, BOB]);
                assert_eq!(
                    state.notice.as_ref().map(|notice| notice.text.as_str()),
                    Some("Could not find not a person")
                );
            })
        });
    }

    #[gpui_kit::test]
    fn a_link_adds_at_most_250_people_and_says_so(cx: &mut TestAppContext) {
        let app = link_state(cx);
        let users: Vec<String> = (0..300)
            .map(|index| format!("00000000-0000-0000-0000-{index:012x}"))
            .collect();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.finish_new_chat_link(
                    users,
                    Vec::new(),
                    None,
                    None,
                    state.link_generation,
                    cx,
                );
                assert_eq!(state.new_chat_people.len(), 250);
                assert_eq!(
                    state.notice.as_ref().map(|notice| notice.text.as_str()),
                    Some("Only the first 250 people were added")
                );
            })
        });
    }

    #[gpui_kit::test]
    fn a_link_naming_several_people_opens_a_draft_when_only_one_is_found(cx: &mut TestAppContext) {
        let app = link_state(cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.finish_new_chat_link(
                    vec![ANN.into(), "nobody@contoso.com".into()],
                    vec![("nobody@contoso.com".into(), None)],
                    None,
                    Some("hello".into()),
                    state.link_generation,
                    cx,
                );
                assert!(state.new_chat);
                assert_eq!(state.selection, None);
                assert_eq!(people_ids(state), [ANN]);
                assert_eq!(
                    state.notice.as_ref().map(|notice| notice.text.as_str()),
                    Some("Could not find nobody@contoso.com")
                );
            })
        });
    }

    #[gpui_kit::test]
    fn an_address_found_before_needs_no_new_lookup(cx: &mut TestAppContext) {
        let app = link_state(cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.directory.address_ids.insert(
                    "ann@contoso.com".into(),
                    crate::data::AddressLookup::Found(ANN.into()),
                );
                // No engine: only the cache can know Ann.
                let generation = state.link_generation;
                state.open_new_chat_link(
                    vec!["Ann@Contoso.com".into()],
                    None,
                    None,
                    generation,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let state = app.read(cx);
            assert_eq!(state.selection, Some(Selection::Chat("19:ann".into())));
            assert!(state.notice.is_none());
        });
    }

    #[test]
    fn teams_user_ids_are_read_and_anything_else_is_not() {
        assert_eq!(teams_user_id(ANN).as_deref(), Some(ANN));
        assert_eq!(
            teams_user_id(&format!("8:orgid:{ANN}")).as_deref(),
            Some(ANN)
        );
        assert_eq!(teams_user_id("28:bot-id").as_deref(), Some("28:bot-id"));
        for other in ["ann", "8:orgid:ann", "28:", "8:live:ann", "0000-0000"] {
            assert_eq!(teams_user_id(other), None, "{other}");
        }
    }

    #[test]
    fn the_notice_names_the_missing_and_the_cap_together() {
        assert_eq!(link_notice(&[], false), None);
        assert_eq!(
            link_notice(&["x".into()], true).as_deref(),
            Some("Could not find x. Only the first 250 people were added")
        );
    }

    #[gpui_kit::test]
    fn a_forwarded_new_chat_link_goes_to_the_browser_where_nobody_can_be_looked_up(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let personal = Mode {
            context: app_base::account_context::TeamsContext::Personal,
            ..Mode::default()
        };
        let app = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), personal)));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.run_remote_command(
                    &crate::call::remote_command::RemoteCommand::OpenLink(NEW_CHAT_LINK.into())
                        .encode(),
                    cx,
                );
                assert!(state.notice.is_none());
            })
        });
        assert_eq!(cx.opened_url().as_deref(), Some(NEW_CHAT_LINK));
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
