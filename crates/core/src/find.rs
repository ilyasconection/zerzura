//! Picks elements out of what was read, and describes them in one short line each.

use crate::platform::{Element, Role, States};

/// Longer names and values are cut here. One page can hold hundreds of lines.
const LONGEST: usize = 80;
const CUT: char = '…';

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub role: Option<Role>,
    pub name: Option<String>,
    pub value: Option<String>,
    pub native_id: Option<String>,
    /// Matches the name or the value.
    pub text: Option<String>,
    /// Whole text instead of a part. Upper and lower case are always the same.
    pub exact: bool,
}

/// Keeps the order of reading.
pub fn matching<'a>(elements: &'a [Element], query: &Query) -> Vec<&'a Element> {
    let wanted = Wanted::new(query);
    elements.iter().filter(|e| wanted.fits(e, query.exact)).collect()
}

/// Puts whole matches before partial ones, so a short list still holds the likely one.
/// Within both groups the order stays.
pub fn whole_first<'a>(mut found: Vec<&'a Element>, query: &Query) -> Vec<&'a Element> {
    let wanted = Wanted::new(query);
    found.sort_by_cached_key(|e| !wanted.fits(e, true));
    found
}

struct Wanted {
    role: Option<Role>,
    name: Option<String>,
    value: Option<String>,
    native_id: Option<String>,
    text: Option<String>,
}

impl Wanted {
    fn new(query: &Query) -> Self {
        let plain = |text: &Option<String>| {
            text.as_deref().map(|text| {
                let text = plain(text);
                // A name copied from a line of `describe` may end with the mark of a cut.
                if query.exact { text } else { text.trim_end_matches(CUT).trim_end().to_string() }
            })
        };
        Self {
            role: query.role,
            name: plain(&query.name),
            value: plain(&query.value),
            native_id: plain(&query.native_id),
            text: plain(&query.text),
        }
    }

    fn fits(&self, element: &Element, exact: bool) -> bool {
        let same = |wanted: &str, text: &str| if exact { plain(text) == wanted } else { plain(text).contains(wanted) };
        let ok = |wanted: &Option<String>, text: &str| wanted.as_deref().is_none_or(|wanted| same(wanted, text));
        self.role.is_none_or(|role| role == element.role)
            && ok(&self.name, &element.name)
            && ok(&self.value, &element.value)
            && ok(&self.native_id, &element.native_id)
            && (ok(&self.text, &element.name) || ok(&self.text, &element.value))
    }
}

/// Lower case, with every run of blanks as one space, one kind of quote, and without characters
/// that take no room.
fn plain(text: &str) -> String {
    let quote = |c| if matches!(c, '"' | '“' | '”' | '‘' | '’') { '\'' } else { c };
    one_line(text).chars().map(quote).flat_map(char::to_lowercase).collect()
}

fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        let start = line.len();
        line.extend(word.chars().filter(|c| !takes_no_room(*c)));
        if start > 0 && line.len() > start {
            line.insert(start, ' ');
        }
    }
    line
}

/// Direction marks, soft hyphens and the like. Apps put them in names, and nobody can see them.
fn takes_no_room(c: char) -> bool {
    c.is_control() || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// One line for the assistant, such as `@s1:e4 button "Save" 120,40 80x24 disabled`.
/// The first pair is the top left corner, the second one the size.
pub fn describe(reference: &str, element: &Element) -> String {
    let mut line = format!("{reference} {}", label(element));
    let value = short(&element.value, LONGEST);
    if !value.is_empty() && element.value != element.name {
        line += &format!(" value \"{value}\"");
    }
    let b = &element.bounds;
    line += &format!(" {},{} {}x{}", b.left, b.top, b.width(), b.height());
    for state in states(&element.states) {
        line += " ";
        line += state;
    }
    line
}

/// Role and name, such as `button "Save"`. Also used in error messages.
pub(crate) fn label(element: &Element) -> String {
    let role = format!("{:?}", element.role).to_lowercase();
    let name = short(&element.name, LONGEST);
    let id = short(&element.native_id, LONGEST / 2);
    if name.is_empty() && !id.is_empty() { format!("{role} \"\" id={id}") } else { format!("{role} \"{name}\"") }
}

fn short(text: &str, longest: usize) -> String {
    let line = one_line(text).replace('"', "'");
    match line.char_indices().nth(longest) {
        Some((end, _)) => format!("{}{CUT}", line[..end].trim_end()),
        None => line,
    }
}

/// Only what is worth a word: an element that is simply not selected says nothing.
fn states(states: &States) -> impl Iterator<Item = &'static str> {
    [
        states.disabled.then_some("disabled"),
        states.offscreen.then_some("offscreen"),
        states.focused.then_some("focused"),
        states.password.then_some("password"),
        states.read_only.then_some("readonly"),
        states.checked.map(|on| if on { "checked" } else { "unchecked" }),
        (states.selected == Some(true)).then_some("selected"),
        states.expanded.map(|on| if on { "expanded" } else { "collapsed" }),
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{element, rect};

    fn page() -> Vec<Element> {
        let mut address = element(4, Role::TextField, "Address", rect(0, 0, 200, 20));
        address.value = "Jalan  Mawar 5".into();
        let mut one = element(5, Role::Button, "", rect(0, 0, 20, 20));
        one.native_id = "num1Button".into();
        vec![
            element(1, Role::Link, "Save as copy", rect(0, 0, 10, 10)),
            element(2, Role::Button, "SAVE", rect(0, 0, 10, 10)),
            element(3, Role::Button, "École\u{a0}\n supérieure", rect(0, 0, 10, 10)),
            address,
            one,
        ]
    }

    fn ids(found: &[&Element]) -> Vec<u64> {
        found.iter().map(|e| e.id.0).collect()
    }

    fn search(query: Query) -> Vec<u64> {
        ids(&matching(&page(), &query))
    }

    fn some(text: &str) -> Option<String> {
        Some(text.into())
    }

    #[test]
    fn without_a_wish_everything_is_returned_in_order() {
        assert_eq!(search(Query::default()), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn case_never_matters_and_parts_match() {
        assert_eq!(search(Query { name: some("save"), ..Query::default() }), [1, 2]);
        assert_eq!(search(Query { name: some("ÉCOLE"), ..Query::default() }), [3]);
        assert_eq!(search(Query { name: some("SUPÉR"), ..Query::default() }), [3]);
    }

    #[test]
    fn exact_wants_the_whole_text() {
        assert_eq!(search(Query { name: some("save"), exact: true, ..Query::default() }), [2]);
        assert!(search(Query { name: some("éc"), exact: true, ..Query::default() }).is_empty());
    }

    #[test]
    fn any_run_of_blanks_is_one_space() {
        assert_eq!(search(Query { name: some(" école  SUPÉRIEURE "), exact: true, ..Query::default() }), [3]);
        assert_eq!(search(Query { value: some("jalan mawar"), ..Query::default() }), [4]);
    }

    #[test]
    fn characters_nobody_can_see_do_not_matter() {
        let marked = [element(1, Role::Text, "\u{200e}Pho\u{ad}to \u{200b} 2", rect(0, 0, 1, 1))];
        assert_eq!(matching(&marked, &Query { name: some("photo 2"), exact: true, ..Query::default() }).len(), 1);
    }

    #[test]
    fn curly_and_straight_quotes_are_the_same() {
        let quoted = [element(1, Role::Button, "Don’t “save”", rect(0, 0, 1, 1))];
        for name in ["don't \"save\"", "don't 'save'"] {
            assert_eq!(matching(&quoted, &Query { name: some(name), exact: true, ..Query::default() }).len(), 1);
        }
    }

    #[test]
    fn text_looks_in_name_and_value() {
        assert_eq!(search(Query { text: some("mawar"), ..Query::default() }), [4]);
        assert_eq!(search(Query { text: some("address"), ..Query::default() }), [4]);
        assert!(search(Query { text: some("nothing"), ..Query::default() }).is_empty());
    }

    #[test]
    fn every_wish_has_to_come_true() {
        assert_eq!(search(Query { role: Some(Role::Button), name: some("save"), ..Query::default() }), [2]);
        assert_eq!(search(Query { native_id: some("num1button"), ..Query::default() }), [5]);
        assert!(search(Query { native_id: some("num1button"), name: some("save"), ..Query::default() }).is_empty());
        assert!(search(Query { value: some("mawar"), name: some("save"), ..Query::default() }).is_empty());
    }

    #[test]
    fn whole_matches_can_go_first() {
        let page = page();
        let query = Query { name: some("save"), ..Query::default() };
        assert_eq!(ids(&whole_first(matching(&page, &query), &query)), [2, 1]);
        let none = Query::default();
        assert_eq!(ids(&whole_first(matching(&page, &none), &none)), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_description_is_one_short_line() {
        let mut save = element(4, Role::Button, "Save\r\n  \"all\"", rect(120, 40, 80, 24));
        save.states.disabled = true;
        assert_eq!(describe("@s1:e4", &save), "@s1:e4 button \"Save 'all'\" 120,40 80x24 disabled");

        save.name = "word ".repeat(5000);
        save.value = "x".repeat(5000);
        let line = describe("@s1:e4", &save);
        assert!(line.chars().count() < 230, "{line}");
        assert!(line.contains("word word…\"") && line.contains("xxx…\""), "{line}");
    }

    #[test]
    fn a_name_copied_from_a_cut_line_still_matches() {
        let long = [element(1, Role::Link, &"word ".repeat(50), rect(0, 0, 9, 9))];
        let line = describe("@s1:e1", &long[0]);
        let copied = line.split('"').nth(1).map(str::to_string);
        assert!(copied.as_deref().is_some_and(|name| name.ends_with(CUT)));
        assert_eq!(matching(&long, &Query { name: copied, ..Query::default() }).len(), 1);
    }

    #[test]
    fn states_are_told_only_when_they_say_something() {
        let mut e = element(1, Role::CheckBox, "Agree", rect(-10, 5, 8, 8));
        e.states.selected = Some(false);
        assert_eq!(describe("@s1:e1", &e), "@s1:e1 checkbox \"Agree\" -10,5 8x8");
        e.states = States { checked: Some(false), selected: Some(true), expanded: Some(false), ..States::default() };
        assert_eq!(describe("@s1:e1", &e), "@s1:e1 checkbox \"Agree\" -10,5 8x8 unchecked selected collapsed");
        e.states = States { offscreen: true, focused: true, password: true, read_only: true, checked: Some(true), ..States::default() };
        assert!(describe("@s1:e1", &e).ends_with("8x8 offscreen focused password readonly checked"));
    }

    #[test]
    fn a_nameless_element_shows_its_id_and_a_value_is_shown_once() {
        let page = page();
        assert_eq!(describe("@s1:e5", &page[4]), "@s1:e5 button \"\" id=num1Button 0,0 20x20");
        assert_eq!(describe("@s1:e4", &page[3]), "@s1:e4 textfield \"Address\" value \"Jalan Mawar 5\" 0,0 200x20");
        let mut same = page[1].clone();
        same.value = same.name.clone();
        assert_eq!(describe("@s1:e2", &same), "@s1:e2 button \"SAVE\" 0,0 10x10");
    }

    #[test]
    fn roles_are_written_as_the_tools_write_them() {
        for role in [Role::TextField, Role::MenuItem, Role::TabList, Role::Other] {
            let e = element(1, role, "x", rect(0, 0, 1, 1));
            let name = serde_json::to_value(role).unwrap();
            assert!(describe("@", &e).starts_with(&format!("@ {} ", name.as_str().unwrap())));
        }
    }
}
