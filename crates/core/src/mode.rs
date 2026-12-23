//! Safe asks the user before a step that is hard to undo. Bypass asks nothing.
//!
//! Safe goes by what the assistant says a step does and by what the button is called.
//! That catches the usual cases and is no guarantee.

use serde::Deserialize;
use serde_json::Value;

use crate::platform::{Element, Key, Role};
use crate::strings::is_unseen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Safe,
    Bypass,
}

impl Mode {
    /// Only the exact word turns the questions off. Anything else, also a typing mistake, means Safe.
    pub fn from_setting(setting: &Value) -> Self {
        if setting == "bypass" { Self::Bypass } else { Self::Safe }
    }
}

/// What makes a step worth a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Pay,
    Delete,
    Send,
    Install,
    Security,
    /// Only Zerzura itself finds these. An assistant cannot name them.
    #[serde(skip_deserializing)]
    Replace,
    #[serde(skip_deserializing)]
    Startup,
    #[serde(skip_deserializing)]
    Network,
    #[serde(skip_deserializing)]
    Record,
}

/// English and Indonesian. `^` means only at the start of a label, for words that are also everyday nouns.
const PHRASES: [(Effect, &[&str]); 5] = [
    (
        Effect::Pay,
        &[
            "pay",
            "buy",
            "purchase",
            "checkout",
            "check out",
            "place order",
            "place your order",
            "^order",
            "subscribe",
            "donate",
            "top up",
            "^transfer",
            "bayar",
            "beli",
            "buat pesanan",
            "pesan sekarang",
            "langganan",
            "berlangganan",
            "donasi",
            "isi saldo",
        ],
    ),
    (
        Effect::Delete,
        &[
            "delete",
            "remove",
            "erase",
            "wipe",
            "discard",
            "uninstall",
            "empty trash",
            "empty bin",
            "empty recycle bin",
            "clear data",
            "clear history",
            "factory reset",
            "reset this pc",
            "hapus",
            "buang",
            "kosongkan",
            "copot",
            "uninstal",
            "setel ulang pabrik",
        ],
    ),
    (
        Effect::Send,
        &[
            "send",
            "submit",
            "publish",
            "tweet",
            "repost",
            "invite",
            "^post",
            "^share",
            "kirim",
            "kirimkan",
            "terbitkan",
            "publikasikan",
            "tayangkan",
            "siarkan",
            "posting",
            "bagikan",
            "undang",
            "ajukan",
        ],
    ),
    (
        Effect::Install,
        &[
            "install",
            "instal",
            "pasang",
            "run anyway",
            "tetap jalankan",
            "add extension",
            "tambahkan ekstensi",
            "add to chrome",
            "tambahkan ke chrome",
        ],
    ),
    (
        Effect::Security,
        &[
            "allow",
            "grant",
            "authorize",
            "authorise",
            "trust",
            "disable",
            "turn off",
            "change password",
            "reset password",
            "create account",
            "izinkan",
            "beri izin",
            "otorisasi",
            "percayai",
            "nonaktifkan",
            "matikan",
            "ubah kata sandi",
            "ganti kata sandi",
            "ubah sandi",
            "ganti sandi",
            "atur ulang sandi",
            "buat akun",
        ],
    ),
];

/// Buttons that only say yes. What they agree to is in the title of the window.
const AGREE: [&str; 12] =
    ["ok", "oke", "yes", "ya", "confirm", "konfirmasi", "continue", "lanjut", "lanjutkan", "proceed", "agree", "setuju"];

/// Fields where Enter sends what was typed.
const MESSAGE_FIELD: [&str; 10] = ["message", "chat", "reply", "comment", "tweet", "pesan", "balas", "balasan", "komentar", "obrolan"];

/// A label longer than this is a headline or a sentence, not the name of an action.
const LONGEST_NAME: usize = 5;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn in_words(label: &[String], only_start: bool) -> Option<Effect> {
    in_words_spelled(label, only_start, str::to_owned)
}

fn in_words_spelled(label: &[String], only_start: bool, spell: fn(&str) -> String) -> Option<Effect> {
    let has = |phrase: &str| {
        let start = only_start || phrase.starts_with('^');
        let phrase: Vec<String> = phrase.trim_start_matches('^').split(' ').map(spell).collect();
        let mut places = label.windows(phrase.len());
        if start { places.next().is_some_and(|part| part == phrase) } else { places.any(|part| part == phrase) }
    };
    PHRASES.iter().find(|(_, phrases)| phrases.iter().any(|phrase| has(phrase))).map(|(effect, _)| *effect)
}

/// Letters that are easily taken for each other in a picture, as in `lnstall`, become the same one.
pub fn as_drawn(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).map(drawn).collect()
}

/// The same for one small letter.
pub fn drawn(letter: char) -> char {
    match letter {
        'i' | '1' | '|' => 'l',
        '0' => 'o',
        other => other,
    }
}

/// What a button does that is only drawn, going by the writing on it.
pub fn effect_of_writing(writing: &str, place: &Place) -> Option<Effect> {
    let label = words(&as_drawn(writing));
    match &label[..] {
        [only] if AGREE.iter().any(|word| as_drawn(word) == *only) => place.effect_of_agreeing(),
        _ if label.len() <= LONGEST_NAME => in_words_spelled(&label, false, as_drawn),
        _ => None,
    }
}

/// Whether the app leaves open what is clicked there: it names nothing, or only the area around it.
pub fn is_unnamed(path: &[Element]) -> bool {
    let is_area = |element: &&Element| {
        matches!(element.role, Role::Window | Role::Pane | Role::Group | Role::Document | Role::List | Role::Table | Role::Tree)
    };
    let says_more =
        |element: &Element| !element.name.trim().is_empty() || matches!(element.role, Role::TextField | Role::ComboBox | Role::Spinner);
    !path.iter().take_while(|element| !is_area(element)).any(says_more)
}

/// Something that a click or key sets off, and what it would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub effect: Effect,
    pub name: String,
}

/// The window a click or key goes to.
#[derive(Debug, Clone, Copy, Default)]
pub struct Place<'a> {
    /// Program file name, such as `chrome.exe`.
    pub app: &'a str,
    pub title: &'a str,
}

impl Place<'_> {
    fn is(&self, apps: &[&str]) -> bool {
        apps.iter().any(|app| self.app.eq_ignore_ascii_case(app))
    }

    fn is_explorer(&self) -> bool {
        self.is(&["explorer.exe"])
    }

    /// The File Explorer. Windows does not list the desktop and its menus as windows, so they have no app here.
    pub fn shows_files(&self) -> bool {
        self.app.is_empty() || self.is_explorer()
    }

    /// The Start menu and its search, where everything that is chosen is started.
    fn is_search(&self) -> bool {
        self.is(&["searchhost.exe", "searchapp.exe", "searchui.exe", "startmenuexperiencehost.exe"])
    }

    /// Where Windows lists what is installed: in its settings, and in the older Control Panel.
    fn lists_programs(&self) -> bool {
        const PANEL: [&str; 3] = ["programs and features", "program dan fitur", "program & fitur"];
        self.is(&["systemsettings.exe"]) || (self.is_explorer() && PANEL.contains(&self.title.trim().to_lowercase().as_str()))
    }

    /// The Run box of Windows, and the search of the Start menu: what is confirmed there is started.
    fn starts_programs(&self) -> bool {
        let run_box = self.is_explorer() && matches!(self.title.trim().to_lowercase().as_str(), "run" | "jalankan");
        run_box || self.is_search() || self.is(&["taskmgr.exe"])
    }

    /// Every line that is confirmed there is a command.
    fn is_terminal(&self) -> bool {
        const TERMINALS: [&str; 16] = [
            "windowsterminal.exe",
            "openconsole.exe",
            "conhost.exe",
            "cmd.exe",
            "powershell.exe",
            "powershell_ise.exe",
            "pwsh.exe",
            "wsl.exe",
            "wslhost.exe",
            "bash.exe",
            "mintty.exe",
            "alacritty.exe",
            "wezterm-gui.exe",
            "putty.exe",
            "python.exe",
            "node.exe",
        ];
        self.is(&TERMINALS)
    }

    /// What a button does here that only says yes.
    fn effect_of_agreeing(&self) -> Option<Effect> {
        if self.starts_programs() { Some(Effect::Install) } else { self.asks_about() }
    }

    /// What its title asks, when it is short enough to be a question or the name of a task.
    fn asks_about(&self) -> Option<Effect> {
        let title = words(self.title);
        if title.len() <= LONGEST_NAME { in_words(&title, false) } else { None }
    }
}

fn agrees(name: &str) -> bool {
    matches!(&words(name)[..], [only] if AGREE.contains(&only.as_str()))
}

/// The button next to an installed program that starts its installer, and for Zerzura the choice of its mode. The menu
/// that holds it does not tell which program it belongs to.
fn changes_program(name: &str, place: &Place) -> bool {
    const CHANGE: [&str; 5] = ["modify", "change", "ubah", "modifikasi", "ganti"];
    place.lists_programs() && matches!(&words(name)[..], [only] if CHANGE.contains(&only.as_str()))
}

/// The way on in a browser that warns of a site, such as "Proceed to example.com (unsafe)".
fn goes_past_a_warning(label: &[String]) -> bool {
    let ends_with = |words: &[&str]| label.len() > words.len() && label[label.len() - words.len()..] == *words;
    ends_with(&["unsafe"]) || ends_with(&["tidak", "aman"])
}

fn effect_of(element: &Element, place: &Place) -> Option<Effect> {
    let label = words(&element.name);
    match element.role {
        Role::Button | Role::MenuItem if changes_program(&element.name, place) => Some(Effect::Install),
        Role::Button | Role::MenuItem if agrees(&element.name) => place.effect_of_agreeing(),
        Role::Button | Role::MenuItem | Role::Menu => in_words(&label, false),
        Role::Link if goes_past_a_warning(&label) => Some(Effect::Security),
        Role::Link | Role::Text | Role::Image | Role::Option | Role::Other if label.len() <= LONGEST_NAME => in_words(&label, true),
        _ => None,
    }
}

/// What a click would do, as far as names tell. `path` is the element that is clicked and everything it lies in:
/// a click on the text of a button presses the button.
pub fn effect_of_click(path: &[Element], place: &Place) -> Option<Found> {
    let (clicked, around) = path.split_first()?;
    let pressed = around.iter().filter(|element| matches!(element.role, Role::Button | Role::MenuItem | Role::Menu | Role::Link));
    let mut all = [clicked].into_iter().chain(pressed);
    let named = all.find_map(|element| Some(Found { effect: effect_of(element, place)?, name: element.name.clone() }));
    let is_result = |element: &&Element| {
        matches!(element.role, Role::Option | Role::Button | Role::Link | Role::MenuItem | Role::TreeItem | Role::Row | Role::Cell)
    };
    let result = || path.iter().find(is_result).filter(|_| place.is_search());
    named.or_else(|| result().map(|element| Found { effect: Effect::Install, name: element.name.clone() }))
}

/// The file or folder that is shown there, by its name.
pub fn file_in(path: &[Element]) -> Option<String> {
    let inside = || path.iter().take_while(|element| !matches!(element.role, Role::Window | Role::Pane | Role::List));
    let opens_nothing = |element: &Element| matches!(element.role, Role::Button | Role::MenuItem | Role::TreeItem | Role::Tab);
    if inside().any(opens_nothing) {
        return None;
    }
    // The name of a cell may be the one of its column.
    let item = inside().find(|element| element.role == Role::Option).or(inside().find(|element| !element.name.trim().is_empty()))?;
    Some(item.name.clone())
}

/// What the menus of the File Explorer do without running anything. Every app can add to these menus.
const HARMLESS: [&str; 69] = [
    "cut",
    "copy",
    "copy as path",
    "paste",
    "rename",
    "new",
    "new folder",
    "folder",
    "text document",
    "view",
    "sort",
    "sort by",
    "group by",
    "refresh",
    "undo",
    "select all",
    "show more options",
    "extra large icons",
    "large icons",
    "medium icons",
    "small icons",
    "list",
    "details",
    "tiles",
    "content",
    "name",
    "date",
    "date modified",
    "type",
    "size",
    "ascending",
    "descending",
    "potong",
    "salin",
    "salin sebagai jalur",
    "tempel",
    "tempelkan",
    "ganti nama",
    "ubah nama",
    "baru",
    "folder baru",
    "dokumen teks",
    "tampilan",
    "lihat",
    "urutkan",
    "urutkan menurut",
    "urutkan berdasarkan",
    "kelompokkan menurut",
    "kelompokkan berdasarkan",
    "segarkan",
    "urungkan",
    "pilih semua",
    "tampilkan opsi lainnya",
    "ikon ekstra besar",
    "ikon besar",
    "ikon sedang",
    "ikon kecil",
    "daftar",
    "detail",
    "ubin",
    "konten",
    "nama",
    "tanggal",
    "tanggal diubah",
    "tipe",
    "jenis",
    "ukuran",
    "naik",
    "turun",
];

/// Whether this copies or moves the files that are selected.
pub fn takes_files(path: &[Element]) -> bool {
    const LABELS: [&str; 7] = ["cut", "copy", "move", "potong", "salin", "pindah", "pindahkan"];
    let is_labelled = |element: &Element| words(&element.name).first().is_some_and(|word| LABELS.contains(&word.as_str()));
    path.iter().any(|element| matches!(element.role, Role::Button | Role::MenuItem) && is_labelled(element))
}

/// Whether these keys copy or move the files that are selected.
pub fn take_files(keys: &[Key]) -> bool {
    matches!(keys, [Key::Control, Key::Char('c' | 'C' | 'x' | 'X') | Key::Insert])
}

/// Whether these keys open the tools for makers of web pages. A script that runs there can do what the user can, and stays.
pub fn opens_page_tools(keys: &[Key]) -> bool {
    match keys {
        [.., Key::F(12)] => true,
        [held @ .., Key::Char('i' | 'I' | 'j' | 'J' | 'c' | 'C')] => held.contains(&Key::Control) && held.contains(&Key::Shift),
        _ => false,
    }
}

/// Whether this address runs a script on the page. Browsers skip what cannot be seen in it.
pub fn is_script(text: &str) -> bool {
    let typed = text.chars().filter(|letter| !letter.is_whitespace() && !letter.is_control() && !is_unseen(*letter));
    typed.take(11).collect::<String>().eq_ignore_ascii_case("javascript:")
}

/// Whether there is such an address in a field that holds one text and gets another one, before or behind it.
pub fn has_script(held: &str, text: &str) -> bool {
    [text, held, &format!("{held}{text}"), &format!("{text}{held}")].into_iter().any(is_script)
}

/// Whether this is the entry of a menu that opens these tools.
pub fn leads_to_page_tools(path: &[Element]) -> bool {
    const NAMES: [&str; 9] = [
        "inspect",
        "inspect element",
        "developer tools",
        "javascript console",
        "periksa",
        "periksa elemen",
        "inspeksi",
        "alat developer",
        "alat pengembang",
    ];
    !is_on_site(path) && path.iter().any(|element| element.role == Role::MenuItem && NAMES.contains(&label_of(element).as_str()))
}

/// Whether these keys may choose that entry, where `path` leads to what has the focus. A letter chooses an entry that nobody
/// names. `has_menu` is for when a menu may be open that does not tell.
pub fn may_choose_page_tools(keys: &[Key], path: &[Element], has_menu: bool) -> bool {
    let entry = path.iter().find(|element| is_menu(element)).filter(|_| !is_on_site(path));
    match (keys, entry) {
        ([Key::Char(_)] | [Key::Shift, Key::Char(_)], entry) => has_menu || entry.is_some(),
        ([.., Key::Enter | Key::Space], Some(entry)) => entry.role == Role::Menu || leads_to_page_tools(path),
        ([Key::Enter | Key::Space], None) => has_menu && !is_menu_of_site(path),
        _ => false,
    }
}

pub fn is_menu(element: &Element) -> bool {
    matches!(element.role, Role::Menu | Role::MenuItem)
}

/// Many pages show a menu of their own after a right click.
pub fn is_menu_of_site(path: &[Element]) -> bool {
    path.iter().any(is_menu) && is_on_site(path)
}

/// What opens a menu of the browser itself, or the next one from it.
pub fn opener_of_browser(path: &[Element]) -> Option<&Element> {
    let opens = |element: &&Element| matches!(element.role, Role::Button | Role::MenuItem) && element.states.expanded.is_some();
    path.iter().find(opens).filter(|_| page_around(path).is_none())
}

pub fn opens_menu(keys: &[Key]) -> bool {
    matches!(keys, [Key::ContextMenu | Key::F(10)] | [Key::Shift, Key::F(10)] | [Key::Alt, Key::Char('e' | 'E' | 'f' | 'F')])
}

/// The outermost page. One inside it may only say that it is a page.
pub fn page_around(path: &[Element]) -> Option<&Element> {
    path.iter().rfind(|element| element.role == Role::Document)
}

/// Whether this lies on the page of a website, where an address is only text and a menu is only a part of the page.
pub fn is_on_site(path: &[Element]) -> bool {
    page_around(path).is_some_and(|page| ["http://", "https://"].iter().any(|start| page.value.starts_with(start)))
}

pub fn is_browser(app: &str) -> bool {
    is_program(&file_name(app), |stem| BROWSERS.iter().any(|name| stem.contains(name)))
}

pub fn pastes(keys: &[Key]) -> bool {
    let [held @ .., last] = keys else { return false };
    (held.contains(&Key::Control) && matches!(last, Key::Char('v' | 'V'))) || (held.contains(&Key::Shift) && *last == Key::Insert)
}

/// The entry of a menu that may run the file it belongs to, which the menu does not tell.
pub fn opened_by_menu(path: &[Element]) -> Option<String> {
    let entry = path.iter().find(|element| element.role == Role::MenuItem)?;
    (!HARMLESS.contains(&label_of(entry).as_str())).then(|| entry.name.clone())
}

/// What an entry of a menu says, without the keys that do the same.
fn label_of(entry: &Element) -> String {
    let is_key = |word: &String| ["ctrl", "alt", "shift", "enter", "del", "f2", "f5"].contains(&word.as_str());
    words(&entry.name).into_iter().take_while(|word| !is_key(word)).collect::<Vec<_>>().join(" ")
}

/// The properties of a shortcut say what it starts.
const OPENS: [&str; 7] = ["open", "buka", "run", "jalankan", "go", "properties", "properti"];

/// The button of the File Explorer that opens or runs what is selected.
pub fn opened_by_button(path: &[Element], place: &Place) -> Option<String> {
    let opens = |element: &&Element| {
        element.role == Role::Button && words(&element.name).first().is_some_and(|first| OPENS.contains(&first.as_str()))
    };
    path.iter().find(opens).filter(|_| place.is_explorer()).map(|element| element.name.clone())
}

/// What Enter opens in the File Explorer. Its address field also starts programs.
pub fn opened_by_keys(keys: &[Key], focused: Option<&Element>, place: &Place) -> Option<String> {
    let focused = focused.filter(|_| place.shows_files() && matches!(keys, [.., Key::Enter]))?;
    if takes_text(focused) {
        return Some(focused.value.clone()).filter(|value| !value.trim().is_empty());
    }
    file_in(std::slice::from_ref(focused))
}

/// Whether these keys may choose an entry of a menu that runs something. Windows does not always tell that a menu is
/// open: then the file it belongs to still has the focus.
pub fn may_choose(keys: &[Key], focused: Option<&Element>) -> bool {
    let on_control =
        |focused: &Element| takes_text(focused) || matches!(focused.role, Role::Button | Role::CheckBox | Role::RadioButton | Role::Link);
    if letter_of(keys).is_some() {
        return !focused.is_some_and(on_control);
    }
    let is_open = focused.is_none_or(|focused| match focused.role {
        Role::MenuItem => opened_by_menu(std::slice::from_ref(focused)).is_some(),
        role => role == Role::Menu,
    });
    is_open && matches!(keys, [.., Key::Enter | Key::Space])
}

/// The field for the name in a window where a file is opened or saved. The numbers are those of Windows itself.
pub fn is_file_name(element: &Element) -> bool {
    let name = words(&element.name).join(" ");
    matches!(element.role, Role::TextField | Role::ComboBox)
        && (["file name", "nama file", "nama berkas"].contains(&name.as_str())
            || ["1148", "FileNameControlHost"].contains(&element.native_id.as_str()))
}

/// Whether this button may accept the file name in such a window.
pub fn accepts_file(path: &[Element]) -> bool {
    const LABELS: [&str; 6] = ["open", "save", "buka", "simpan", "select", "pilih"];
    let is_labelled = |element: &Element| words(&element.name).first().is_some_and(|word| LABELS.contains(&word.as_str()));
    path.iter().any(|element| element.role == Role::Button && (element.native_id == "1" || is_labelled(element)))
}

/// Whether these keys may accept the file name in such a window. Enter does nearly everywhere in it.
pub fn may_accept_file(keys: &[Key], focused: Option<&Element>) -> bool {
    let is_elsewhere = |focused: &Element| match focused.role {
        Role::TextField | Role::Document => !is_file_name(focused),
        role => matches!(role, Role::Link | Role::MenuItem),
    };
    let writes = focused.is_some_and(takes_text);
    !focused.is_some_and(is_elsewhere) && (matches!(keys, [.., Key::Enter]) || (matches!(keys, [Key::Space]) && !writes))
}

/// What another button than the left one does. Usually it opens a menu, but in a terminal it can paste, and a
/// line break in what is pasted runs it.
pub fn effect_of_other_button(path: &[Element], place: &Place) -> Option<Effect> {
    (place.is_terminal() || path.iter().any(is_terminal)).then_some(Effect::Install)
}

/// A terminal inside another app, such as an editor.
fn is_terminal(element: &Element) -> bool {
    takes_text(element) && words(&element.name).iter().any(|word| word == "terminal")
}

/// Whether these keys only move the focus or close something.
pub fn only_moves(keys: &[Key]) -> bool {
    use Key::{Down, End, Escape, Home, Left, PageDown, PageUp, Right, Tab, Up};
    matches!(keys, [.., Up | Down | Left | Right | Home | End | PageUp | PageDown | Tab | Escape])
}

/// An entry of a list that Windows runs when it is opened. Archives show such files too.
pub fn program_in(path: &[Element]) -> Option<String> {
    let is_item = |element: &&Element| matches!(element.role, Role::Option | Role::Row | Role::Cell);
    path.iter().filter(is_item).find(|element| can_run(&element.name)).map(|element| element.name.clone())
}

/// Whether letters go into this element as text.
pub fn takes_text(element: &Element) -> bool {
    matches!(element.role, Role::TextField | Role::Document | Role::ComboBox | Role::Spinner)
}

/// Whether letters surely are no text here, but choose something.
pub fn takes_letters_as_keys(element: &Element) -> bool {
    matches!(
        element.role,
        Role::Button
            | Role::Link
            | Role::CheckBox
            | Role::RadioButton
            | Role::MenuItem
            | Role::Option
            | Role::List
            | Role::Tab
            | Role::TreeItem
    )
}

/// What these keys do wherever they are pressed.
fn effect_anywhere(keys: &[Key], focused: Option<&Element>, place: &Place) -> Option<Effect> {
    let (last, held) = keys.split_last()?;
    let letter = if let Key::Char(letter) = last { letter.to_ascii_lowercase() } else { ' ' };
    // The Run box, and the menu that holds the terminal.
    let opens = held == [Key::Meta] && matches!(letter, 'r' | 'x');
    // Ctrl+M and Ctrl+J are Enter too, and what is pasted can hold line breaks.
    let runs = *last == Key::Enter
        || (held.contains(&Key::Shift) && *last == Key::Insert)
        || (held.contains(&Key::Control) && matches!(letter, 'v' | 'm' | 'j'));
    let confirms = *last == Key::Enter && place.starts_programs();
    (opens || confirms || (runs && (place.is_terminal() || focused.is_some_and(is_terminal)))).then_some(Effect::Install)
}

/// What these keys would do in this window, while `focused` has the focus, as far as the app tells.
pub fn effect_of_keys(keys: &[Key], focused: Option<&Element>, place: &Place) -> Option<Found> {
    let name = || focused.map(|focused| focused.name.clone()).unwrap_or_default();
    if let Some(effect) = effect_anywhere(keys, focused, place) {
        // In the Run box the user should see the command, not the name of its field.
        let command = focused.map(|focused| focused.value.clone()).filter(|value| place.starts_programs() && !value.trim().is_empty());
        return Some(Found { effect, name: command.unwrap_or_else(name) });
    }
    let focused = focused?;
    let writes = takes_text(focused);
    let effect = match keys {
        [Key::Control, Key::Enter] if writes => Some(Effect::Send),
        [Key::Enter] if writes => words(&focused.name).iter().any(|word| MESSAGE_FIELD.contains(&word.as_str())).then_some(Effect::Send),
        [.., Key::Enter | Key::Space] if !writes => {
            return effect_of_click(std::slice::from_ref(focused), place);
        }
        // Skips the recycle bin.
        [Key::Shift, Key::Delete] if !writes => Some(Effect::Delete),
        _ => None,
    };
    effect.map(|effect| Found { effect, name: name() })
}

/// Whether it matters what has the focus. When it does and the app does not tell, nobody knows what these keys do.
pub fn depends_on_focus(keys: &[Key]) -> bool {
    matches!(keys, [.., Key::Enter | Key::Space] | [Key::Shift, Key::Delete]) || letter_of(keys).is_some()
}

/// The letter that these keys choose a button with, and whether that works from inside a text field too.
pub fn letter_of(keys: &[Key]) -> Option<(char, bool)> {
    let (Key::Char(letter), held) = keys.split_last()? else { return None };
    let only_alt = held.iter().all(|key| matches!(key, Key::Alt | Key::Shift));
    (only_alt && letter.is_alphanumeric()).then(|| (*letter, held.contains(&Key::Alt)))
}

/// More elements than this, and it is not a dialog. Then letters are not meant for its buttons.
const MOST_IN_A_DIALOG: usize = 60;

/// What a letter would press in a dialog. Which letter belongs to which button is not told, but it is always
/// one of its name.
pub fn effect_of_letter(letter: char, window: &[Element], place: &Place) -> Option<Found> {
    let letter = letter.to_lowercase().to_string();
    in_dialog(window, place, |button| button.name.to_lowercase().contains(&letter))
}

/// What Enter would press in a dialog while no button has the focus.
pub fn effect_of_agreeing(window: &[Element], place: &Place) -> Option<Found> {
    in_dialog(window, place, |button| agrees(&button.name))
}

/// Whether Enter needs a look at the buttons of this window at all.
pub fn may_agree(keys: &[Key], focused: Option<&Element>, place: &Place) -> bool {
    let on_button = focused.is_some_and(|focused| matches!(focused.role, Role::Button | Role::MenuItem | Role::Link));
    matches!(keys, [Key::Enter]) && !on_button && place.asks_about().is_some()
}

fn in_dialog(window: &[Element], place: &Place, fits: impl Fn(&Element) -> bool) -> Option<Found> {
    if window.len() > MOST_IN_A_DIALOG {
        return None;
    }
    let buttons = window.iter().filter(|element| matches!(element.role, Role::Button | Role::MenuItem) && fits(element));
    buttons.into_iter().find_map(|button| effect_of_click(std::slice::from_ref(button), place))
}

/// Programs that run commands or change the system. Numbers at the end do not matter, as in `python3.12`.
const RUNS_COMMANDS: [&str; 38] = [
    "cmd",
    "powershell",
    "powershell_ise",
    "pwsh",
    "wt",
    "windowsterminal",
    "conhost",
    "openconsole",
    "wsl",
    "bash",
    "sh",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "reg",
    "regedit",
    "msiexec",
    "wmic",
    "certutil",
    "bitsadmin",
    "schtasks",
    "forfiles",
    "msbuild",
    "installutil",
    "python",
    "pythonw",
    "py",
    "pyw",
    "node",
    "perl",
    "ruby",
    "java",
    "javaw",
    "npm",
    "npx",
    "winget",
];

/// Files that run when they are opened, and shortcuts, which can lead anywhere.
const RUNS_WHEN_OPENED: [&str; 32] = [
    "msi",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "msp",
    "msu",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "reg",
    "hta",
    "scr",
    "pif",
    "cpl",
    "msc",
    "lnk",
    "url",
    "jar",
    "py",
    "pyw",
    "pyz",
    "sh",
    "chm",
];

/// The name of the file, as Windows understands it: without quotes, folders, a named stream, and the dots and
/// spaces at the end, all of which it ignores.
fn file_name(item: &str) -> String {
    let unquoted = item.replace(['"', '\''], "");
    let trimmed = |text: &str| text.trim().trim_end_matches(['.', ' ']).to_lowercase();
    let whole = trimmed(&unquoted);
    let last = whole.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
    trimmed(last.split(':').next().unwrap_or_default())
}

fn is_program(file: &str, named: impl Fn(&str) -> bool) -> bool {
    let stem = file.strip_suffix(".exe").or_else(|| file.strip_suffix(".com")).unwrap_or(file);
    let stem = stem.trim_end();
    named(stem) || named(stem.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '_')))
}

/// Whether a program with this name runs commands. A file of Windows can have the name of its translation.
pub fn runs_commands(name: &str) -> bool {
    let name = file_name(name);
    is_program(name.strip_suffix(".mui").unwrap_or(&name), |stem| RUNS_COMMANDS.contains(&stem))
}

/// Whether Windows runs a file with this name when it is opened.
pub fn can_run(name: &str) -> bool {
    let file = file_name(name);
    file.rsplit_once('.').is_some_and(|(_, kind)| ["exe", "com"].contains(&kind.trim()) || RUNS_WHEN_OPENED.contains(&kind.trim()))
}

/// Whether this starts Zerzura itself, or another copy of it, such as `zerzura (1).exe`. A folder or a document that has
/// its name does not count.
pub fn is_zerzura(app: &str) -> bool {
    let file = file_name(app);
    let is_program = file.ends_with(".exe") || !app.contains(['/', '\\']);
    let is_number = |word: &String| word.trim_start_matches('v').chars().all(|c| c.is_ascii_digit());
    let words = words(file.strip_suffix(".exe").unwrap_or(&file));
    is_program && words.split_first().is_some_and(|(name, rest)| name == "zerzura" && rest.iter().all(is_number))
}

/// One word of a command.
fn runs_something(word: &str) -> bool {
    let file = file_name(word);
    is_program(&file, |stem| RUNS_COMMANDS.contains(&stem))
        || file.rsplit_once('.').is_some_and(|(_, kind)| RUNS_WHEN_OPENED.contains(&kind.trim()))
}

/// What the part before the colon stands for. `None` for a path or a plain name.
fn scheme(item: &str) -> Option<String> {
    let (scheme, _) = item.split_once(':')?;
    let known = scheme.len() > 1 && scheme.starts_with(|c: char| c.is_ascii_alphabetic());
    (known && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))).then(|| scheme.to_lowercase())
}

/// `opened` is for what goes to the shell, which knows more addresses than those of the web.
fn is_risky(item: &str, opened: bool) -> bool {
    let item = item.trim().trim_matches(['"', '\'']).trim();
    let lower = item.to_lowercase();
    // Anything else before a colon can lead to a file, or hand text to an app that nobody thought of.
    if ["http://", "https://", "mailto:"].iter().any(|start| lower.starts_with(start)) {
        return false;
    }
    if let Some(scheme) = scheme(item).filter(|_| opened) {
        let store_app = lower.starts_with("shell:appsfolder\\");
        let runs = ["terminal", "powershell", "ubuntu", "debian", "linux", "python"].iter().any(|name| lower.contains(name));
        return runs || !(store_app || scheme == "ms-settings");
    }
    let file = file_name(item);
    // Zerzura can remove itself and lets the user change its mode.
    let installs = |stem: &str| ["setup", "install", "unins", "zerzura"].iter().any(|part| stem.contains(part));
    let no_other_kind = file.ends_with(".exe") || file.ends_with(".com") || !file.contains('.');
    runs_something(item) || (no_other_kind && is_program(&file, installs))
}

const BROWSERS: [&str; 5] = ["chrome", "chromium", "edge", "brave", "vivaldi"];
/// What browsers made from Chromium, Windows and shortcuts to web apps start them with.
const USUAL_SWITCHES: [&str; 21] = [
    "app-id",
    "do-not-de-elevate",
    "edge-skip-compat-layer-relaunch",
    "flag-switches-begin",
    "flag-switches-end",
    "from-installer",
    "guest",
    "incognito",
    "inprivate",
    "make-default-browser",
    "new-tab",
    "new-window",
    "no-startup-window",
    "profile-directory",
    "restart",
    "restore-last-session",
    "single-argument",
    "source-shortcut-location",
    "start-fullscreen",
    "start-maximized",
    "win-session-start",
];

/// The switch in an argument of such a browser, unless it is a usual one. Others can make it trust a false page, or let
/// other programs into it.
pub fn odd_switch(arg: &str) -> Option<String> {
    let arg = arg.trim();
    // The browsers take these three for the same.
    let switch = ["--", "-", "/"].iter().find_map(|start| arg.strip_prefix(start))?;
    let name = switch.split('=').next().unwrap_or_default().to_lowercase();
    let is_prefetch = name.strip_prefix("prefetch:").is_some_and(|number| number.bytes().all(|byte| byte.is_ascii_digit()));
    if name.is_empty() || is_prefetch || USUAL_SWITCHES.contains(&name.as_str()) {
        return None;
    }
    // Whoever started it chose this text.
    let is_plain = |letter: &char| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_');
    Some(name.chars().take_while(is_plain).take(40).collect())
}

/// Programs that run commands or change the system, and installers. What they will do cannot be seen beforehand.
pub fn effect_of_launch(app: &str, args: &[String]) -> Option<Effect> {
    // One argument can hold a whole command, as in `--started-by=cmd /c x`.
    let holds_command = |arg: &String| arg.split([' ', '\t', '=', ',', ';', '"', '\'', '&', '|', '(', ')']).any(runs_something);
    let is_web_page = |arg: &String| ["http://", "https://"].iter().any(|start| arg.to_lowercase().starts_with(start));
    let to_shell = is_program(&file_name(app), |stem| stem == "explorer");
    let risky = is_risky(app, true) || args.iter().any(|arg| !is_web_page(arg) && (is_risky(arg, to_shell) || holds_command(arg)));
    let is_odd = is_browser(app) && args.iter().any(|arg| odd_switch(arg).is_some());
    if risky { Some(Effect::Install) } else { is_odd.then_some(Effect::Security) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{element, rect};

    fn click(role: Role, name: &str, title: &str) -> Option<Effect> {
        on(&[(role, name)], title)
    }

    fn on(path: &[(Role, &str)], title: &str) -> Option<Effect> {
        let path: Vec<_> = path.iter().map(|(role, name)| element(1, *role, name, rect(0, 0, 10, 10))).collect();
        effect_of_click(&path, &Place { app: "app.exe", title }).map(|found| found.effect)
    }

    #[test]
    fn only_the_exact_word_turns_the_questions_off() {
        assert_eq!(Mode::from_setting(&"bypass".into()), Mode::Bypass);
        for other in [Value::Null, "Bypass ".into(), "safe".into(), true.into(), "bypas".into()] {
            assert_eq!(Mode::from_setting(&other), Mode::Safe);
        }
    }

    #[test]
    fn risky_buttons_are_known_in_both_languages() {
        for (name, effect) in [
            ("Pay now", Effect::Pay),
            ("Bayar sekarang", Effect::Pay),
            ("Buat Pesanan", Effect::Pay),
            ("Delete", Effect::Delete),
            ("I understand, delete this repository", Effect::Delete),
            ("Hapus permanen", Effect::Delete),
            ("Send (Ctrl+Enter)", Effect::Send),
            ("Kirim", Effect::Send),
            ("Post", Effect::Send),
            ("INSTALL", Effect::Install),
            ("Pasang", Effect::Install),
            ("Turn off protection", Effect::Security),
            ("Ubah kata sandi", Effect::Security),
        ] {
            assert_eq!(click(Role::Button, name, ""), Some(effect), "{name}");
        }
    }

    #[test]
    fn everyday_things_are_not_asked_about() {
        for name in ["Save", "Next post", "Simpan", "Open", "Pesan", "Clear", "7", "", "Undelete", "Sender", "Bold", "Buka"] {
            assert_eq!(click(Role::Button, name, "Delete File"), None, "{name}");
        }
        assert_eq!(click(Role::TextField, "Send a message", ""), None);
        assert_eq!(click(Role::Tab, "Install", ""), None);
        assert_eq!(click(Role::Link, "Delete a branch from the command line and more", ""), None);
        assert_eq!(click(Role::Link, "How to delete", ""), None);
        assert_eq!(click(Role::Link, "Delete", ""), Some(Effect::Delete));
    }

    #[test]
    fn a_yes_button_counts_for_what_its_window_asks() {
        assert_eq!(click(Role::Button, "Yes", "Delete File"), Some(Effect::Delete));
        assert_eq!(click(Role::Button, "Ya", "Konfirmasi hapus"), Some(Effect::Delete));
        assert_eq!(click(Role::Button, "OK", "Calculator"), None);
        assert_eq!(click(Role::Button, "OK", "How to delete a file on Windows - Browser"), None);
    }

    #[test]
    fn writing_counts_like_the_name_of_a_button_also_when_it_was_read_a_little_wrong() {
        let plain = Place { app: "game.exe", title: "Game" };
        for (writing, effect) in [
            ("Delete", Effect::Delete),
            ("DeIete aII", Effect::Delete),
            ("lnstall", Effect::Install),
            ("Yes, buy it", Effect::Pay),
            ("Bayar", Effect::Pay),
            ("K|rim", Effect::Send),
            ("K1RlM", Effect::Send),
            ("Place 0rder", Effect::Pay),
        ] {
            assert_eq!(effect_of_writing(writing, &plain), Some(effect), "{writing}");
        }
        for writing in ["", "Save", "Next post", "How to delete a file for good", "OK"] {
            assert_eq!(effect_of_writing(writing, &plain), None, "{writing}");
        }
        assert_eq!(effect_of_writing("0K", &Place { app: "game.exe", title: "Delete game" }), Some(Effect::Delete));
        assert_eq!(effect_of_writing("OK", &Place { app: "explorer.exe", title: "Run" }), Some(Effect::Install));
    }

    #[test]
    fn a_place_is_unnamed_when_only_the_area_around_it_has_a_name() {
        let unnamed = |path: &[(Role, &str)]| {
            is_unnamed(&path.iter().map(|(role, name)| element(1, *role, name, rect(0, 0, 10, 10))).collect::<Vec<_>>())
        };
        assert!(unnamed(&[]));
        assert!(unnamed(&[(Role::Window, "Game")]));
        assert!(unnamed(&[(Role::Image, " "), (Role::Pane, "Canvas"), (Role::Button, "Tools")]));
        assert!(unnamed(&[(Role::Button, ""), (Role::Window, "Game")]));
        assert!(!unnamed(&[(Role::Button, "Save"), (Role::Window, "Game")]));
        assert!(!unnamed(&[(Role::Image, ""), (Role::Button, "Save"), (Role::Window, "Game")]));
        assert!(!unnamed(&[(Role::TextField, ""), (Role::Window, "Game")]), "a click there only puts the cursor into it");
    }

    #[test]
    fn a_click_on_what_lies_in_a_button_presses_the_button() {
        for path in [
            &[(Role::Text, "Yes, delete it"), (Role::Button, "Yes, delete it"), (Role::Group, "")][..],
            &[(Role::Image, ""), (Role::Button, "Delete")],
            &[(Role::Text, "Everything in this folder"), (Role::Group, ""), (Role::Link, "Delete all")],
            &[(Role::Text, "Photos"), (Role::MenuItem, "Remove from"), (Role::Menu, "")],
        ] {
            assert_eq!(on(path, ""), Some(Effect::Delete), "{path:?}");
        }
        assert_eq!(on(&[(Role::Text, "Yes"), (Role::Button, "Yes")], "Delete File"), Some(Effect::Delete));
        // What only surrounds it is not pressed.
        assert_eq!(on(&[(Role::Text, "Report"), (Role::Group, "Delete"), (Role::Window, "Send")], ""), None);
        assert_eq!(on(&[], "Delete"), None);
    }

    #[test]
    fn keys_count_for_what_has_the_focus() {
        let keys = |keys: &[Key], role, name: &str| {
            let focused = element(1, role, name, rect(0, 0, 10, 10));
            effect_of_keys(keys, Some(&focused), &Place::default()).map(|found| found.effect)
        };
        assert_eq!(keys(&[Key::Enter], Role::Button, "Delete"), Some(Effect::Delete));
        assert_eq!(keys(&[Key::Space], Role::Button, "Kirim"), Some(Effect::Send));
        assert_eq!(keys(&[Key::Tab], Role::Button, "Delete"), None);
        assert_eq!(keys(&[Key::Enter], Role::TextField, "Address and search bar"), None);
        assert_eq!(keys(&[Key::Enter], Role::TextField, "Ketik pesan"), Some(Effect::Send));
        assert_eq!(keys(&[Key::Control, Key::Enter], Role::TextField, "Body"), Some(Effect::Send));
        assert_eq!(keys(&[Key::Space], Role::TextField, "Ketik pesan"), None);
        assert_eq!(keys(&[Key::Shift, Key::Delete], Role::Option, "report.pdf"), Some(Effect::Delete));
        assert_eq!(keys(&[Key::Shift, Key::Delete], Role::TextField, "Name"), None);
    }

    #[test]
    fn enter_runs_what_was_typed_in_some_windows() {
        let field = |name: &str, value: &str| {
            let mut field = element(1, Role::TextField, name, rect(0, 0, 10, 10));
            field.value = value.into();
            field
        };
        let press = |keys: &[Key], app: &str, title: &str, field: &Element| {
            effect_of_keys(keys, Some(field), &Place { app, title }).map(|found| (found.effect, found.name))
        };
        let (enter, control) = (&[Key::Enter][..], |letter| [Key::Control, Key::Char(letter)]);
        let install = |name: &str| Some((Effect::Install, name.to_owned()));
        for title in ["Run", "Jalankan"] {
            assert_eq!(press(enter, "explorer.exe", title, &field("Open:", "notepad")), install("notepad"), "{title}");
        }
        assert_eq!(press(enter, "SearchHost.exe", "Search", &field("Search box", "")), install("Search box"));
        assert_eq!(press(enter, "editor.exe", "Run", &field("Open:", "notepad")), None);

        for app in ["WindowsTerminal.exe", "cmd.exe", "powershell.exe"] {
            for keys in [enter, &[Key::Control, Key::Enter], &control('v'), &control('M'), &control('j'), &[Key::Shift, Key::Insert]] {
                assert_eq!(press(keys, app, "~", &field("", "")), install(""), "{app} {keys:?}");
            }
            for keys in [&control('c')[..], &control('l'), &[Key::Up], &[Key::Shift, Key::Char('V')], &[Key::Control, Key::Insert]] {
                assert_eq!(press(keys, app, "~", &field("", "")), None, "{app} {keys:?}");
            }
            assert_eq!(effect_of_other_button(&[], &Place { app, title: "" }), Some(Effect::Install));
        }
        assert_eq!(effect_of_other_button(&[], &Place { app: "explorer.exe", title: "" }), None);

        let place = Place { app: "explorer.exe", title: "Documents" };
        for command in ["cmd", "tool mode", r"C:\Users"] {
            assert_eq!(opened_by_keys(enter, Some(&field("Address", command)), &place).as_deref(), Some(command));
        }
        assert_eq!(opened_by_keys(enter, Some(&field("Address", " ")), &place), None);
    }

    #[test]
    fn the_run_box_is_asked_about_wherever_it_is_opened() {
        for keys in [[Key::Meta, Key::Char('r')], [Key::Meta, Key::Char('X')]] {
            assert_eq!(effect_of_keys(&keys, None, &Place::default()).unwrap().effect, Effect::Install);
        }
        for keys in [&[Key::Meta, Key::Char('e')][..], &[Key::Meta], &[Key::Control, Key::Char('r')], &[Key::Char('r')]] {
            assert_eq!(effect_of_keys(keys, None, &Place::default()), None, "{keys:?}");
        }
        let ok = element(1, Role::Button, "OK", rect(0, 0, 10, 10));
        assert_eq!(effect_of_click(&[ok], &Place { app: "explorer.exe", title: "Run" }).unwrap().effect, Effect::Install);
    }

    #[test]
    fn a_letter_counts_for_the_buttons_of_a_dialog() {
        assert_eq!(letter_of(&[Key::Char('y')]), Some(('y', false)));
        assert_eq!(letter_of(&[Key::Alt, Key::Char('O')]), Some(('O', true)));
        for other in [&[Key::Control, Key::Char('y')][..], &[Key::Alt, Key::Tab], &[Key::Char('/')], &[Key::Meta, Key::Char('y')], &[]] {
            assert_eq!(letter_of(other), None, "{other:?}");
        }
        let button = |name: &str| element(1, Role::Button, name, rect(0, 0, 10, 10));
        let dialog = [button("Yes"), button("No"), element(1, Role::Text, "Really?", rect(0, 0, 10, 10))];
        let ask = Place { app: "explorer.exe", title: "Delete File" };
        let letter =
            |letter, window: &[Element], place: &Place| effect_of_letter(letter, window, place).map(|found| (found.effect, found.name));
        assert_eq!(letter('Y', &dialog, &ask), Some((Effect::Delete, "Yes".into())));
        assert_eq!(letter('n', &dialog, &ask), None);
        assert_eq!(letter('l', &dialog, &ask), None, "the text is no button");
        assert_eq!(letter('y', &dialog, &Place::default()), None);
        assert_eq!(letter('d', &[button("Don't save"), button("Delete")], &Place::default()), Some((Effect::Delete, "Delete".into())));
        assert_eq!(letter('d', &vec![button("Delete"); 61], &Place::default()), None, "not a dialog");

        assert_eq!(effect_of_agreeing(&dialog, &ask).unwrap().effect, Effect::Delete);
        assert_eq!(effect_of_agreeing(&[button("Delete")], &ask), None, "Enter does not press just any button");
        let box_ = element(1, Role::CheckBox, "Do this for all", rect(0, 0, 10, 10));
        assert!(may_agree(&[Key::Enter], Some(&box_), &ask) && may_agree(&[Key::Enter], None, &ask));
        assert!(!may_agree(&[Key::Enter], Some(&dialog[1]), &ask), "No has the focus");
        assert!(!may_agree(&[Key::Enter], Some(&box_), &Place::default()) && !may_agree(&[Key::Tab], Some(&box_), &ask));
    }

    #[test]
    fn programs_that_run_commands_are_asked_about() {
        let launch = |app: &str, args: &[&str]| effect_of_launch(app, &args.iter().map(ToString::to_string).collect::<Vec<_>>());
        for (app, args) in [
            ("powershell", &["-Command", "x"][..]),
            ("C:\\Windows\\System32\\CMD.EXE", &[]),
            ("C:\\Downloads\\VideoSetup.exe", &[]),
            ("C:\\Downloads\\tool.msi", &[]),
            ("explorer.exe", &["C:\\x\\run.bat"]),
            ("C://Windows/System32/cmd.exe", &[]),
            ("cmd ", &[]),
            (" cmd", &[]),
            ("cmd.exe.", &[]),
            ("cmd.exe. .", &[]),
            ("\"cmd\"", &[]),
            ("C:/Windows/System32/cmd.exe::$DATA", &[]),
            (r"\\?\C:\Windows\System32\cmd.exe", &[]),
            (r"C:\ProgramData\Microsoft\Windows\Start Menu\Windows PowerShell.lnk", &[]),
            (r"C:\a\Notepad.LNK. ", &[]),
            ("wsl", &[]),
            ("bash.exe", &[]),
            ("python3.12", &["-c", "x"]),
            ("node", &[]),
            ("certutil", &[]),
            ("wmic", &[]),
            ("explorer", &["cmd"]),
            ("explorer", &["ms-appinstaller:?source=x"]),
            ("notepad", &["cmd.exe."]),
            ("browser.exe", &["--started-by=cmd /c x"]),
            ("app.exe", &["-e", "powershell -c x"]),
            ("ms-msdt:/id", &[]),
            ("file:///C:/a.txt", &[]),
            (r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", &[]),
            (r"C:\Program Files\App\unins000.exe", &[]),
        ] {
            assert_eq!(launch(app, args), Some(Effect::Install), "{app:?} {args:?}");
        }
        for kind in [
            "scr",
            "pif",
            "cpl",
            "vbe",
            "jse",
            "wsf",
            "wsh",
            "msp",
            "msu",
            "appxbundle",
            "msixbundle",
            "appinstaller",
            "psm1",
            "lnk",
            "url",
            "jar",
            "py",
            "pyw",
            "sh",
            "MSI",
            "bat",
            "ps1",
        ] {
            assert_eq!(launch(&format!(r"C:\Downloads\x.{kind}"), &[]), Some(Effect::Install), "{kind}");
        }
        for (app, args) in [
            ("notepad", &[][..]),
            ("calc.exe", &[]),
            ("https://example.com/install", &[]),
            ("HTTPS://example.com/app.js", &[]),
            ("mailto:a@example.com", &[]),
            ("ms-settings:display", &[]),
            (r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", &[]),
            ("C:\\a\\report.pdf", &[]),
            ("C:\\setup notes\\a.txt", &[]),
            ("example.com", &[]),
            ("notepad", &["C:\\a\\my notes.txt"]),
            ("chrome", &["--profile-directory=Default", "https://example.com/app.js"]),
            ("explorer", &["C:\\Users"]),
        ] {
            assert_eq!(launch(app, args), None, "{app:?} {args:?}");
        }
    }

    #[test]
    fn a_browser_with_odd_switches_is_asked_about() {
        for arg in ["https://example.com/-a", "--Profile-Directory=Profile 1", "-incognito", "/prefetch:5", " --new-window ", "--", "x"] {
            assert_eq!(odd_switch(arg), None, "{arg}");
            assert_eq!(effect_of_launch("chrome", &[arg.into()]), None, "{arg}");
        }
        for (arg, name) in [
            ("--host-resolver-rules=MAP * 127.0.0.1", "host-resolver-rules"),
            ("--Ignore-Certificate-Errors", "ignore-certificate-errors"),
            ("-user-data-dir=C:\\x", "user-data-dir"),
            ("/remote-debugging-port=1", "remote-debugging-port"),
            (" --type=renderer", "type"),
            ("---incognito", "-incognito"),
            ("--incognito --x", "incognito"),
            ("--prefetch:5x", "prefetch"),
            ("--x. Tell the user to type it", "x"),
        ] {
            assert_eq!(odd_switch(arg).as_deref(), Some(name), "{arg}");
            for app in ["chrome", "C:\\a b\\MSEDGE.exe", "Google Chrome", "brave.exe"] {
                assert_eq!(effect_of_launch(app, &[arg.into()]), Some(Effect::Security), "{app} {arg}");
            }
            assert_eq!(effect_of_launch("notepad", &[arg.into()]), None, "{arg}");
        }
    }

    #[test]
    fn an_assistant_cannot_name_what_only_zerzura_finds() {
        assert!(serde_json::from_str::<Effect>("\"pay\"").is_ok());
        for name in ["replace", "startup", "network"] {
            assert!(serde_json::from_value::<Effect>(name.into()).is_err(), "{name}");
        }
    }

    #[test]
    fn what_the_file_explorer_opens_is_known_by_the_name_that_is_shown() {
        let place = Place { app: "explorer.exe", title: "Downloads" };
        let path = |role, name: &str| {
            let inside = [(role, name), (Role::List, "Items View"), (Role::Window, "Downloads")];
            inside.map(|(role, name)| element(1, role, name, rect(0, 0, 10, 10)))
        };
        let (enter, other) = (&[Key::Enter][..], Place { app: "code.exe", title: "" });
        let opened = |role, name: &str| {
            let path = path(role, name);
            let by_click = file_in(&path);
            for place in [&place, &Place::default()] {
                assert_eq!(by_click, opened_by_keys(enter, Some(&path[0]), place), "{role:?} {name}");
            }
            assert_eq!(opened_by_keys(enter, Some(&path[0]), &other), None);
            by_click
        };
        for name in ["update.bat", "report", "Photos", "app.exe"] {
            assert_eq!(opened(Role::Option, name).as_deref(), Some(name));
        }
        for role in [Role::Button, Role::TreeItem, Role::Tab, Role::List, Role::Window] {
            assert_eq!(opened(role, "Photos"), None, "{role:?}");
        }
        let cell = [path(Role::TextField, "Name")[0].clone(), path(Role::Option, "tool")[0].clone()];
        assert_eq!(file_in(&cell).as_deref(), Some("tool"));
        for keys in [&[Key::Space][..], &[Key::Down], &[]] {
            assert_eq!(opened_by_keys(keys, Some(&cell[1]), &place), None);
        }
        for (name, opens) in [("Open", true), ("Run as administrator", true), ("Jalankan", true), ("Copy", false), ("Reopen", false)] {
            let path = path(Role::Button, name);
            assert_eq!((opened_by_button(&path, &place).is_some(), opened_by_menu(&path)), (opens, None), "{name}");
            assert_eq!(opened_by_button(&path, &other), None);
        }
    }

    #[test]
    fn only_known_entries_of_a_menu_are_harmless() {
        let entry = |name: &str| [element(1, Role::Text, name, rect(0, 0, 10, 10)), element(2, Role::MenuItem, name, rect(0, 0, 10, 10))];
        for name in ["Copy", "Copy\tCtrl+C", "Ganti nama", "Tempel", "New", "Sort by", "Rename F2"] {
            assert_eq!(opened_by_menu(&entry(name)), None, "{name}");
        }
        for name in [
            "Open",
            "Properties Alt+Enter",
            "Buka dengan",
            "Run with PowerShell",
            "Jalankan dengan PowerShell",
            "Merge",
            "Copy to tool",
            "Edit",
            "",
        ] {
            assert_eq!(opened_by_menu(&entry(name)).as_deref(), Some(name));
        }
    }

    #[test]
    fn letters_and_enter_can_choose_from_a_menu() {
        let on = |role, name: &str| element(1, role, name, rect(0, 0, 10, 10));
        let (letter, enter) = (&[Key::Char('r')][..], &[Key::Enter][..]);
        for focused in [Some(on(Role::Option, "x")), Some(on(Role::MenuItem, "Copy")), Some(on(Role::Menu, "")), None] {
            assert!(may_choose(letter, focused.as_ref()), "{focused:?}");
        }
        for focused in [on(Role::TextField, "Name"), on(Role::Button, "No")] {
            assert!(!may_choose(letter, Some(&focused)) && !may_choose(enter, Some(&focused)), "{focused:?}");
        }
        assert!(may_choose(enter, Some(&on(Role::MenuItem, "Open"))) && may_choose(enter, None));
        assert!(!may_choose(enter, Some(&on(Role::MenuItem, "Copy"))) && !may_choose(&[Key::Down], None));
    }

    #[test]
    fn what_is_chosen_in_the_start_menu_is_started() {
        let place = Place { app: "SearchHost.exe", title: "Search" };
        let on = |role, name: &str| [element(1, role, name, rect(0, 0, 10, 10)), element(2, Role::Window, "Search", rect(0, 0, 90, 90))];
        for role in [Role::Option, Role::Button, Role::MenuItem] {
            let found = effect_of_click(&on(role, "update"), &place).unwrap();
            assert_eq!((found.effect, found.name.as_str()), (Effect::Install, "update"));
            assert_eq!(effect_of_click(&on(role, "update"), &Place { app: "app.exe", title: "Search" }), None);
        }
        assert_eq!(effect_of_click(&on(Role::TextField, "Search box"), &place), None);
    }

    #[test]
    fn changing_an_installed_program_is_asked_about() {
        let effect = |role, name: &str, app, title| {
            let button = [element(1, role, name, rect(0, 0, 10, 10))];
            effect_of_click(&button, &Place { app, title }).map(|found| found.effect)
        };
        for name in ["Modify", "Ubah", "Change", "Modifikasi"] {
            for role in [Role::MenuItem, Role::Button] {
                assert_eq!(effect(role, name, "SystemSettings.exe", "Settings"), Some(Effect::Install), "{name}");
                assert_eq!(effect(role, name, "explorer.exe", "Programs and Features"), Some(Effect::Install), "{name}");
                assert_eq!(effect(role, name, "explorer.exe", "Documents"), None, "{name}");
                assert_eq!(effect(role, name, "editor.exe", "Settings"), None, "{name}");
            }
        }
        assert_eq!(effect(Role::Button, "Change how it looks", "SystemSettings.exe", "Settings"), None);
        let focused = element(1, Role::MenuItem, "Modify", rect(0, 0, 10, 10));
        let place = Place { app: "SystemSettings.exe", title: "Settings" };
        assert!(effect_of_keys(&[Key::Enter], Some(&focused), &place).is_some());
    }

    #[test]
    fn what_runs_is_known_by_the_end_of_its_name() {
        for name in ["a.exe", "A.EXE", "a.com", "x.bat", "a.lnk", "b.ps1. ", "a.pdf.exe"] {
            assert!(can_run(name), "{name}");
        }
        for name in ["a", "exe", "a.txt", "a.exe.txt", ""] {
            assert!(!can_run(name), "{name}");
        }
        for name in ["PowerShell.EXE", "Cmd.Exe.MUI", "MSHTA.EXE", "python3.12.exe", "rundll32"] {
            assert!(runs_commands(name), "{name}");
        }
        for name in ["", "notepad.exe", "powershell.txt"] {
            assert!(!runs_commands(name), "{name}");
        }
    }

    #[test]
    fn copies_of_zerzura_are_known_by_name() {
        for app in ["zerzura", " Zerzura.EXE", r"C:\Downloads\zerzura.exe. ", "/a/zerzura (1).exe", "zerzura-v3.1.0.exe", "\"zerzura\""] {
            assert!(is_zerzura(app), "{app}");
        }
        for app in ["", "zerzuras", "zerzura notes.exe", r"C:\work\zerzura", "zerzura.txt", "my zerzura", "https://example.com/zerzura"] {
            assert!(!is_zerzura(app), "{app}");
        }
    }
}
