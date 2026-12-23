//! Fills in passwords that the assistant only knows by name.

use serde::Deserialize;
use serde_json::json;

use super::{Access, Call, Group, Output, Subject, TIME_TO_ALLOW, Task, Tool, act, invalid};
use crate::hand::{Combo, Permit};
use crate::mode::{Mode, takes_text};
use crate::platform::{Element, ElementId, Elements, Fields, Key, Role, WindowId};
use crate::presence::{Answer, Question};
use crate::secrets::{Kind, Place, Secret};
use crate::{Error, ErrorKind, Result};

pub fn group() -> Group {
    Group {
        advice: "Passwords: fill them in with fill_secret, by the name the user keeps them under (see secret_list). You never see the value: \
answers show [secret] instead, and pictures cover the field. Never ask the user for a password.",
        tools: vec![
            Tool::new::<Fill>(
                "fill_secret",
                "Fill a field with a secret the user keeps, without seeing it. Only a name, such as username or email, goes into a field that \
is no password field. At a new website or app the user is asked first.",
                json!({
                    "name": { "type": "string", "description": "From secret_list" },
                    "field": { "type": "string", "description": "What of it, such as username or password" },
                    "ref_id": { "type": "string" },
                }),
                &["name", "field", "ref_id"],
            ),
            Tool::new::<List>("secret_list", "List the names of the secrets the user keeps, without values.", json!({}), &[])
                .only_looks()
                .not_in_batch(),
        ],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {}

impl Task for List {
    fn access(&self) -> Access {
        Access::Free
    }
    fn run(self, call: &Call) -> Result<Output> {
        let secrets = call.hub.secrets.list(&*call.hub.platform)?;
        let lines: Vec<_> = secrets.into_iter().map(|(name, fields)| format!("{name:?}: {}", fields.join(", "))).collect();
        Ok(Output::text(lines.join("\n")))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fill {
    name: String,
    field: String,
    ref_id: String,
}

/// What must stay the same from the question to the last moment.
#[derive(PartialEq)]
struct Target {
    place: Place,
    role: Role,
    native_id: String,
    hides: bool,
}

impl Task for Fill {
    fn check(&self) -> Result<()> {
        if self.name.trim().is_empty() || self.field.trim().is_empty() {
            return Err(invalid("name and field must not be empty."));
        }
        Ok(())
    }
    /// The question about it is asked in both modes, once it is known where the secret goes.
    fn subject(&self, call: &Call) -> Result<Subject> {
        Ok(Subject { window: Some(call.session.element(&self.ref_id)?.0), ..Subject::default() })
    }
    fn run(self, call: &Call) -> Result<Output> {
        let hub = call.hub;
        let kind = self.kind();
        // Before the user is asked about something that is not there. The value itself does not wait for the answer.
        let (name, _) = hub.secrets.get(&self.name, &self.field, &*hub.platform)?;
        let (window, element) = call.session.element(&self.ref_id)?;
        if kind == Kind::Secret {
            hub.platform.check_not_filmed(window)?;
        }
        call.reveal(window, &element)?;
        let target = self.target(call, window, element.id)?;
        let places = hub.secrets.places(&name, kind, &*hub.platform);
        let is_known = places.iter().any(|allowed| target.place.is_covered_by(allowed));
        if !is_known || !target.place.stays_the_same() || hub.config.mode == Mode::Safe {
            self.ask(call, &name, &target.place, (!is_known).then_some(&places))?;
            // The question took the focus.
            call.reveal(window, &element)?;
        }

        let (_, value) = hub.secrets.get(&name, &self.field, &*hub.platform)?;
        if kind == Kind::Secret {
            hub.platform.hide_from_now_on(value.text())?;
        }
        let place = hub.platform.locate(element.id)?;
        call.check()?;
        let is_new = kind == Kind::Secret && hub.platform.cover_from_now_on(window, &Element { bounds: place, ..element.clone() })?;
        // Minutes may have passed, and a page can change at any moment, so this is the last thing to look at.
        let last_look = self.target(call, window, element.id).and_then(|now| {
            if now != target {
                return Err(Error::new(ErrorKind::Stale, "The page or the field changed meanwhile. Nothing was filled in. Look again."));
            }
            call.watch.check()
        });
        if last_look.is_err() && is_new {
            hub.platform.uncover(element.id);
        }
        last_look?;
        let got_all = match hub.platform.fill(element.id, value.text()) {
            Err(e) if e.kind == ErrorKind::Unsupported => {
                self.type_in(call, window, &element, &target, &value)?;
                None
            }
            filled => filled?,
        };
        drop(value);
        hub.log(
            json!({ "event": "filled-secret", "secret": name, "field": self.field, "place": target.place.to_string(), "all": got_all }),
        );
        if got_all == Some(false) {
            let text = "The field did not take the whole value. It may hold a part of it. Do not send it. Tell the user, who may have to \
type it.";
            return Err(Error::new(ErrorKind::Failed, text));
        }
        let mut text = format!("Filled in {:?} of {name:?} at {}.", self.field, target.place);
        if got_all.is_none() {
            text += " The app does not tell whether all of it got there.";
        }
        if hub.secrets.remember(&name, kind, target.place, &*hub.platform).is_err() {
            text += " That the user allowed it could not be kept, so the next time they are asked again.";
        }
        Ok(Output::text(text))
    }
}

impl Fill {
    /// Any other word than the known ones leads to no value.
    fn kind(&self) -> Kind {
        Kind::of(&self.field).unwrap_or(Kind::Secret)
    }

    /// Where the value would go now, when it may go there at all.
    fn target(&self, call: &Call, window: WindowId, element: ElementId) -> Result<Target> {
        let refused = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} Nothing was filled in.")));
        let nothing = |e: Error| Error::new(e.kind, format!("{} Nothing was filled in.", e.message));
        // The page is the last thing to look at.
        let scripts = if self.kind() == Kind::Secret { call.hub.platform.check_no_scripts(window) } else { Ok(()) };
        let field = call.platform().field(window, element).map_err(nothing)?;
        if !field.hides && self.kind() == Kind::Secret {
            return refused(
                "This is no password field, so everybody could read the value there. Only a name, such as username or email, goes into other \
fields.",
            );
        }
        let element = field.element;
        if element.states.disabled || element.states.read_only || !takes_text(&element) {
            return refused("Nothing can be typed there now.");
        }
        let place = Place::of(&field.surroundings)?;
        if !matches!(place, Place::App(_)) {
            scripts?;
        }
        Ok(Target { place, role: element.role, native_id: element.native_id, hides: field.hides })
    }

    /// `elsewhere` is where it was allowed so far, when this place is new.
    fn ask(&self, call: &Call, name: &str, place: &Place, elsewhere: Option<&Vec<Place>>) -> Result<()> {
        let hub = call.hub;
        let question = Question {
            text: hub.strings.may_fill(name, &self.field, place, elsewhere.map(Vec::as_slice)),
            choices: vec![hub.strings.allow.into(), hub.strings.refuse.into()],
            allow_text: false,
            read_aloud: false,
            timeout: TIME_TO_ALLOW,
        };
        let denied = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} Nothing was filled in.")));
        let answer = hub.ask(&question, call.cancel).map_err(|e| match e.kind {
            ErrorKind::Stopped => e,
            _ => Error::new(ErrorKind::Denied, format!("The user could not be asked: {} Nothing was filled in.", e.message)),
        })?;
        let yes = answer == Answer::Choice { choice: hub.strings.allow.into(), text: None };
        hub.log(json!({ "event": "asked-to-fill", "secret": name, "field": self.field, "place": place.to_string(), "allowed": yes }));
        match answer {
            _ if yes => Ok(()),
            Answer::TimedOut => denied("The user did not answer in time. Do not try another way. Tell the user."),
            _ => denied("The user did not allow it. Do not try another way. Tell the user."),
        }
    }

    /// For fields that cannot be filled in one go. Every key only goes out while this field has the focus.
    fn type_in(&self, call: &Call, window: WindowId, element: &Element, target: &Target, value: &Secret) -> Result<()> {
        act::focus(call, window, element)?;
        let is_here = || -> Result<()> {
            let place = call.platform().locate(element.id)?;
            let is_it = |focused: Element| {
                (focused.role, &focused.native_id) == (target.role, &target.native_id) && !focused.bounds.intersect(&place).is_empty()
            };
            let has_focus = call.focus()?.is_some_and(is_it) && call.platform().foreground()? == Some(window);
            if !has_focus || !self.target(call, window, element.id).is_ok_and(|now| now == *target) {
                return Err(Error::new(ErrorKind::Failed, "The field lost the focus, or the page changed."));
            }
            call.watch.check()
        };
        // Selects what is there, so it is replaced.
        for keys in [vec![Key::End], vec![Key::Shift, Key::Home]] {
            is_here()?;
            call.hand().press(&Combo(keys))?;
        }
        let in_part = |e: Error| Error::new(e.kind, format!("{} Only a part of the value was typed. Do not send it.", e.message));
        for letter in value.text().chars() {
            is_here().map_err(in_part)?;
            call.platform().character(letter).map_err(in_part)?;
        }
        Ok(())
    }
}
