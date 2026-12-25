//! What the user reads on the screen. Answers to the assistant are always in English.

use std::time::Duration;

use crate::mode::Effect;
use crate::secrets::{Kind, Place};

/// From here on the user reads how long ago the computer was used.
const LONG_AGO: Duration = Duration::from_secs(10);

pub struct Strings {
    pub stop: &'static str,
    pub done: &'static str,
    pub ask_title: &'static str,
    pub send: &'static str,
    pub yes: &'static str,
    pub no: &'static str,
    /// The choice to type another answer.
    pub other: &'static str,
    pub allow: &'static str,
    pub refuse: &'static str,
    wants_to: &'static str,
    /// When nobody knows what the step does.
    click_or_press: &'static str,
    says: &'static str,
    unread: &'static str,
    allow_it: &'static str,
    at: &'static str,
    folder: &'static str,
    left_out: &'static str,
    /// After the name of an assistant.
    wants: &'static str,
    use_screen: &'static str,
    own_words: &'static str,
    in_use: &'static str,
    used_before: &'static str,
    goes_on: &'static str,
    not_before: &'static str,
    pub wait_for_me: &'static str,
    pub not_now: &'static str,
    /// In the menu of the icon.
    pub ask_first: &'static str,
    /// In the order of [`Effect`].
    effects: [&'static str; 9],
    /// `{version}` and `{folder}` are filled in.
    pub update: &'static str,
    pub install: &'static str,
    pub later: &'static str,
    pub which_mode: &'static str,
    pub safe: &'static str,
    pub about_safe: &'static str,
    pub bypass: &'static str,
    pub about_bypass: &'static str,
    pub caution: &'static str,
    pub sure_about_bypass: &'static str,
    pub turn_on_bypass: &'static str,
    pub keep_safe: &'static str,
    pub sure_about_admin: &'static str,
    pub turn_on_admin: &'static str,
    pub keep_usual: &'static str,
    pub installed: &'static str,
    pub cannot_read: &'static str,
    pub not_installed: &'static str,
    pub removed: &'static str,
    pub not_removed: &'static str,
    pub now_safe: &'static str,
    pub now_bypass: &'static str,
    pub mode_not_changed: &'static str,
    pub now_admin: &'static str,
    pub now_no_admin: &'static str,
    pub admin_not_changed: &'static str,
    pub admin_went_off: &'static str,
    fill_in_name: &'static str,
    fill_in_secret: &'static str,
    of: &'static str,
    on_site: &'static str,
    in_app: &'static str,
    in_browser: &'static str,
    inside: &'static str,
    never_used: &'static str,
    used_elsewhere: &'static str,
    unknown_page: &'static str,
    pub keep_secrets: &'static str,
    about_secrets: &'static str,
    pub delete_files: &'static str,
    about_files: &'static str,
    about_comments: &'static str,
    pub leave_files: &'static str,
    pub delete_them: &'static str,
    pub stop_secrets: &'static str,
    pub about_stop_secrets: &'static str,
    pub now_secrets: &'static str,
    pub files_left: &'static str,
    pub now_no_secrets: &'static str,
    pub secrets_not_changed: &'static str,
    pub saved_but_off: &'static str,
    pub older: &'static str,
    /// `{installed}` and `{version}` are filled in.
    pub about_older: &'static str,
    pub keep_newer: &'static str,
    pub install_older: &'static str,
}

/// What the user is asked to allow.
#[derive(Default)]
pub struct Request<'a> {
    /// What the step does as far as Zerzura can tell, and what the assistant says it does.
    pub found: Option<Effect>,
    pub said: Option<Effect>,
    /// What is on the screen there could not be read.
    pub unread: bool,
    /// What is clicked, or the whole command.
    pub what: &'a str,
    pub folder: &'a str,
    pub window: &'a str,
}

static ENGLISH: Strings = Strings {
    stop: "Stop",
    done: "Done",
    ask_title: "Your assistant is asking",
    send: "Send",
    yes: "Yes",
    no: "No",
    other: "Other",
    allow: "Allow",
    refuse: "Don't allow",
    wants_to: "Your assistant wants to",
    click_or_press: "click or press something",
    says: "Your assistant itself calls it:",
    unread: "Zerzura could not read what is there, so it cannot tell what this step does.",
    allow_it: "Allow this?",
    at: "in",
    folder: "in the folder",
    left_out: "characters in the middle are not shown",
    wants: "wants to",
    use_screen: "use the mouse and the screen",
    own_words: "In its own words:",
    in_use: "You seem to be using this computer right now.",
    used_before: "You used this computer {seconds} seconds ago.",
    goes_on: "It goes on by itself once nobody has touched the mouse or the keyboard for {seconds} seconds.",
    not_before: "You did not allow it before.",
    wait_for_me: "Wait until I'm done",
    not_now: "Don't",
    ask_first: "Ask first when I'm using the computer",
    effects: [
        "pay or order something",
        "delete something",
        "send something to other people",
        "install or run a program",
        "change security or an account",
        "replace files that are already there",
        "put something where it runs by itself, for example when you sign in or open Excel",
        "use files on another computer, which then learns who you are",
        "record this window as a video. Everything that is shown in it will be saved on this computer",
    ],
    update: "Zerzura {version} is ready in {folder}. Install it now? It takes a few seconds.",
    install: "Install",
    later: "Later",
    which_mode: "How should Zerzura work?",
    safe: "Safe (recommended)",
    about_safe: "It asks you on the screen before it pays, deletes or sends something, installs a program or changes security.",
    bypass: "Bypass. Caution!",
    about_bypass: "It does not ask first, so a mistake or a trap on a web page can cost you money or data.",
    caution: "Caution!",
    sure_about_bypass: "In Bypass, your assistant pays, deletes and sends without asking you. Turn it on?",
    turn_on_bypass: "Turn on Bypass",
    keep_safe: "Keep Safe",
    sure_about_admin: "Your assistant can then change everything on this computer without asking you, also Windows itself, the files of other \
users and the protection against viruses. A mistake can make Windows unusable.\n\nIt also weakens this computer: a harmful program that already \
runs under your name can use Zerzura to get the same rights without a question.\n\nIf you go on, Windows asks you once more. Turn it on?",
    turn_on_admin: "Allow administrator rights",
    keep_usual: "Leave it as it is",
    installed: "Zerzura is installed and starts by itself from now on. Turn it on or off in the MCP menu of your assistant.",
    cannot_read: "Windows cannot read text in pictures yet: add a language such as English (United States) in Settings > Time & language > \
Language & region.",
    not_installed: "Zerzura could not be installed.",
    removed: "Zerzura is removed. Its settings and its key are still in",
    not_removed: "Zerzura could not be removed.",
    now_safe: "Zerzura works in Safe now. It asks you before a step that is hard to undo.",
    now_bypass: "Zerzura works in Bypass now. It pays, deletes and sends without asking you.",
    mode_not_changed: "The mode could not be changed.",
    now_admin: "Your assistant can use administrator rights now. Turn this off again with: zerzura admin off.",
    now_no_admin: "Your assistant has no administrator rights anymore.",
    admin_not_changed: "The administrator rights could not be changed.",
    admin_went_off: "Your assistant has no administrator rights anymore, because another version is installed now. To allow them again: zerzura admin on.",
    fill_in_name: "fill in a user name or email address of yours. Your yes does not count for the password.",
    fill_in_secret: "fill in a secret of yours, such as a password, without seeing it.",
    of: "of",
    on_site: "on the website",
    in_app: "in the app",
    in_browser: "in the browser",
    inside: "inside a page of",
    never_used: "It was never used before.",
    used_elsewhere: "Caution! So far it was only used at:",
    unknown_page: "Caution! This app shows pages, and Zerzura cannot tell whose page this is.",
    keep_secrets: "Keep these secrets in Zerzura?",
    about_secrets: "Your assistant can then have them filled in without seeing them. At a new website or app, Zerzura asks you first.\n\nIn \
Bypass this is not enough to keep them from your assistant: a program it starts can open what Zerzura keeps, and can press the buttons of a \
question.",
    delete_files: "Delete the original files now?",
    about_files: "Zerzura has its own copy now. As long as these files are there, your assistant can open them.\n\nZerzura never shows you \
its copy, and removing Zerzura deletes it. So keep your passwords somewhere else too, such as in a password manager. Deleted files do not go to \
the Recycle Bin.",
    about_comments: "Caution! What stands behind a # in them is not in that copy.",
    leave_files: "Leave them",
    delete_them: "Delete them",
    stop_secrets: "Delete all secrets from Zerzura?",
    about_stop_secrets: "Zerzura deletes its copy of them, and forgets where you allowed them. Other copies stay as they are.",
    now_secrets: "Zerzura keeps these secrets now. Your assistant calls each one by the name of its file.",
    files_left: "These files could not be deleted, or were changed meanwhile. Delete them yourself:",
    now_no_secrets: "Zerzura keeps no secrets anymore.",
    secrets_not_changed: "The secrets could not be changed.",
    saved_but_off: "Your choice is saved, but Zerzura does not answer yet. If that stays so, sign out of Windows and in again.",
    older: "Install an older version?",
    about_older: "Zerzura {installed} is installed. This one is older: {version}.",
    keep_newer: "Keep the newer one",
    install_older: "Install the older one",
};

static INDONESIAN: Strings = Strings {
    stop: "Hentikan",
    done: "Selesai",
    ask_title: "Asisten bertanya",
    send: "Kirim",
    yes: "Ya",
    no: "Tidak",
    other: "Lainnya",
    allow: "Izinkan",
    refuse: "Jangan",
    wants_to: "Asisten ingin",
    click_or_press: "mengeklik atau menekan sesuatu",
    says: "Asisten sendiri menyebutnya:",
    unread: "Zerzura tidak bisa membaca isinya, jadi tidak tahu apa akibat langkah ini.",
    allow_it: "Izinkan?",
    at: "di",
    folder: "di folder",
    left_out: "huruf di tengah tidak ditampilkan",
    wants: "ingin",
    use_screen: "memakai mouse dan layar",
    own_words: "Kata asisten:",
    in_use: "Sepertinya Anda sedang memakai komputer ini.",
    used_before: "Komputer ini terakhir Anda pakai {seconds} detik lalu.",
    goes_on: "Pekerjaan lanjut sendiri bila mouse dan keyboard tidak disentuh selama {seconds} detik.",
    not_before: "Sebelumnya Anda tidak mengizinkannya.",
    wait_for_me: "Tunggu saya selesai",
    not_now: "Jangan",
    ask_first: "Tanya dulu saat saya memakai komputer",
    effects: [
        "membayar atau memesan sesuatu",
        "menghapus sesuatu",
        "mengirim sesuatu ke orang lain",
        "memasang atau menjalankan program",
        "mengubah keamanan atau akun",
        "mengganti berkas yang sudah ada",
        "menaruh sesuatu di tempat yang isinya berjalan sendiri, misalnya saat Anda masuk ke komputer atau membuka Excel",
        "memakai berkas di komputer lain, dan komputer itu jadi tahu siapa Anda",
        "merekam jendela ini menjadi video. Semua yang tampil di dalamnya akan tersimpan di komputer ini",
    ],
    update: "Zerzura versi {version} sudah siap di {folder}. Pasang sekarang? Perlu beberapa detik.",
    install: "Pasang",
    later: "Nanti",
    which_mode: "Bagaimana Zerzura bekerja?",
    safe: "Safe (disarankan)",
    about_safe: "Bertanya di layar dulu sebelum membayar, menghapus, mengirim, memasang program, atau mengubah keamanan.",
    bypass: "Bypass. Caution!",
    about_bypass: "Tidak bertanya dulu, jadi kekeliruan atau jebakan di halaman web bisa menghabiskan uang atau menghapus data Anda.",
    caution: "Caution!",
    sure_about_bypass: "Di mode Bypass, asisten membayar, menghapus, dan mengirim tanpa bertanya kepada Anda. Nyalakan?",
    turn_on_bypass: "Nyalakan Bypass",
    keep_safe: "Tetap Safe",
    sure_about_admin: "Asisten lalu bisa mengubah apa pun di komputer ini tanpa bertanya kepada Anda, termasuk Windows sendiri, berkas pengguna \
lain, dan perlindungan dari virus. Satu kekeliruan bisa membuat Windows tidak bisa dipakai.\n\nKomputer ini juga menjadi lebih lemah: program \
jahat yang sudah berjalan atas nama Anda bisa memakai Zerzura untuk mendapat hak yang sama tanpa ditanya.\n\nBila dilanjutkan, Windows bertanya \
sekali lagi. Nyalakan?",
    turn_on_admin: "Izinkan hak administrator",
    keep_usual: "Biarkan seperti sekarang",
    installed: "Zerzura terpasang dan mulai sekarang menyala sendiri. Nyalakan atau matikan di menu MCP asisten Anda.",
    cannot_read: "Windows belum bisa membaca tulisan di gambar: tambahkan bahasa seperti Inggris (Amerika Serikat) di Setelan > Waktu & bahasa > \
Bahasa & wilayah.",
    not_installed: "Zerzura gagal dipasang.",
    removed: "Zerzura sudah dicopot. Setelan dan kuncinya masih ada di",
    not_removed: "Zerzura gagal dicopot.",
    now_safe: "Sekarang Zerzura bekerja di mode Safe. Ia bertanya dulu sebelum langkah yang sulit dibatalkan.",
    now_bypass: "Sekarang Zerzura bekerja di mode Bypass. Ia membayar, menghapus, dan mengirim tanpa bertanya kepada Anda.",
    mode_not_changed: "Mode gagal diganti.",
    now_admin: "Sekarang asisten bisa memakai hak administrator. Matikan lagi dengan: zerzura admin off.",
    now_no_admin: "Asisten tidak lagi punya hak administrator.",
    admin_not_changed: "Hak administrator gagal diganti.",
    admin_went_off: "Asisten tidak lagi punya hak administrator, karena versi lain dipasang. Untuk mengizinkannya lagi: zerzura admin on.",
    fill_in_name: "mengisikan nama pengguna atau alamat email Anda. Izin ini tidak berlaku untuk kata sandinya.",
    fill_in_secret: "mengisikan rahasia Anda, misalnya kata sandi, tanpa melihat isinya.",
    of: "dari",
    on_site: "di situs",
    in_app: "di aplikasi",
    in_browser: "di peramban",
    inside: "di dalam halaman",
    never_used: "Isian ini belum pernah dipakai.",
    used_elsewhere: "Caution! Selama ini isian ini hanya dipakai di:",
    unknown_page: "Caution! Aplikasi ini menampilkan halaman, dan Zerzura tidak bisa memastikan halaman ini milik siapa.",
    keep_secrets: "Simpan rahasia ini di Zerzura?",
    about_secrets: "Asisten lalu bisa meminta rahasia itu diisikan tanpa melihat isinya. Di situs atau aplikasi baru, Zerzura bertanya dulu \
kepada Anda.\n\nDi mode Bypass ini belum cukup untuk menjauhkan rahasia itu dari asisten: program yang dijalankannya bisa membuka simpanan \
Zerzura, dan bisa menekan tombol di kotak pertanyaan.",
    delete_files: "Hapus berkas aslinya sekarang?",
    about_files: "Zerzura sudah punya salinannya sendiri. Selama berkas ini masih ada, asisten bisa membukanya.\n\nZerzura tidak pernah \
memperlihatkan salinannya, dan salinan itu ikut terhapus bila Zerzura dihapus. Jadi simpan juga kata sandi Anda di tempat lain, misalnya di \
pengelola kata sandi. Berkas yang dihapus tidak masuk ke Recycle Bin.",
    about_comments: "Perhatian! Catatan di belakang tanda # di dalamnya tidak ikut tersalin.",
    leave_files: "Biarkan",
    delete_them: "Hapus",
    stop_secrets: "Hapus semua rahasia dari Zerzura?",
    about_stop_secrets: "Zerzura menghapus salinannya dan melupakan tempat yang pernah Anda izinkan. Salinan lain tetap ada.",
    now_secrets: "Sekarang Zerzura menyimpan rahasia ini. Asisten menyebut masing-masing dengan nama berkasnya.",
    files_left: "Berkas ini gagal dihapus, atau sempat berubah. Hapus sendiri:",
    now_no_secrets: "Zerzura tidak lagi menyimpan rahasia.",
    secrets_not_changed: "Rahasia gagal diganti.",
    saved_but_off: "Pilihan Anda tersimpan, tetapi Zerzura belum menjawab. Bila tetap begitu, keluar dari Windows lalu masuk lagi.",
    older: "Pasang versi yang lebih lama?",
    about_older: "Zerzura {installed} sudah terpasang. Yang ini lebih lama: {version}.",
    keep_newer: "Tetap yang lebih baru",
    install_older: "Pasang yang lebih lama",
};

impl Strings {
    /// English unless the language is known.
    pub fn of(language: &str) -> &'static Self {
        let start: String = language.chars().take(2).collect::<String>().to_lowercase();
        if start == "id" { &INDONESIAN } else { &ENGLISH }
    }

    /// The names come from the screen or from the assistant, so they are shown as quotes. What does not fit is
    /// left out in the middle and said, because the end of a command matters as much as its start.
    pub fn may_i(&self, request: &Request) -> String {
        let name = |effect: Effect| self.effects[effect as usize];
        let effect = request.found.or(request.said).map_or(self.click_or_press, name);
        let mut text = format!("{} {effect}.", self.wants_to);
        if let Some(said) = request.said.filter(|said| request.found.is_some_and(|found| found != *said)) {
            text += &format!("\n{} {}.", self.says, name(said));
        }
        if request.unread {
            text += &format!("\n{}", self.unread);
        }
        text += "\n";
        let (what, left_out) = middle_out(request.what, LONGEST_WHAT);
        if !what.is_empty() {
            text += &format!("\n\"{what}\"");
        }
        if left_out > 0 {
            text += &format!("\n({left_out} {})", self.left_out);
        }
        for (place, name) in [(self.folder, request.folder), (self.at, request.window)] {
            let (name, _) = middle_out(name, LONGEST_PLACE);
            if !name.is_empty() {
                text += &format!("\n{place} \"{name}\"");
            }
        }
        format!("{}\n\n{}", text.trim_end(), self.allow_it)
    }

    /// Asks for the mouse and the screen. The name and the task come from the other side, so they are shown as quotes.
    /// `last_used` is how long ago the user was at work, and none when that is not why this is asked. `goes_on_after` is for a
    /// question that needs no answer once the computer was left alone for so long.
    pub fn may_use_screen(
        &self,
        client: Option<&str>,
        task: Option<&str>,
        last_used: Option<Duration>,
        goes_on_after: Option<Duration>,
    ) -> String {
        let quote = |text: &str, most| format!("\"{}\"", middle_out(text, most).0);
        let who = client.map_or_else(|| self.wants_to.into(), |name| format!("{} {}", quote(name, LONGEST_NAME), self.wants));
        let task = task.map(|task| format!("\n{} {}", self.own_words, quote(task, LONGEST_PLACE))).unwrap_or_default();
        let seconds = |text: &str, time: Duration| text.replace("{seconds}", &time.as_secs().max(1).to_string());
        let mut why = match last_used {
            None => self.not_before.to_owned(),
            Some(ago) if ago < LONG_AGO => self.in_use.to_owned(),
            Some(ago) => seconds(self.used_before, ago),
        };
        if let Some(quiet) = goes_on_after {
            why += &format!(" {}", seconds(self.goes_on, quiet));
        }
        format!("{who} {}.{task}\n\n{why}\n\n{}", self.use_screen, self.allow_it)
    }

    /// Asks about filling in one value of a secret. `elsewhere` is where its kind was used so far, when this place is new.
    pub fn may_fill(&self, secret: &str, field: &str, place: &Place, elsewhere: Option<&[Place]>) -> String {
        let quote = |name: &str| format!("\"{}\"", middle_out(name, LONGEST_PLACE).0);
        let fill_in = match Kind::of(field) {
            Some(Kind::Name) => self.fill_in_name,
            _ => self.fill_in_secret,
        };
        let mut text = format!("{} {fill_in}\n\n{} {} {}", self.wants_to, quote(field), self.of, quote(secret));
        text += &self.at_place(place);
        if let Place::Viewer(_) = place {
            text += &format!("\n\n{}", self.unknown_page);
        }
        match elsewhere {
            None => {}
            Some([]) => text += &format!("\n\n{}", self.never_used),
            Some(places) => {
                text += &format!("\n\n{}", self.used_elsewhere);
                places.iter().rev().take(MOST_PLACES).for_each(|place| text += &self.at_place(place));
            }
        }
        format!("{text}\n\n{}", self.allow_it)
    }

    fn at_place(&self, place: &Place) -> String {
        match place {
            Place::App(path) | Place::Viewer(path) => format!("\n{} \"{}\"", self.in_app, middle_out(path, LONGEST_PLACE).0),
            Place::Site { host, within, browser } => {
                let around: String = within.iter().map(|page| format!("\n{} \"{}\"", self.inside, end_of(page))).collect();
                let name = browser.rsplit(['\\', '/']).next().unwrap_or_default();
                format!("\n{} \"{}\"{around}\n{} \"{name}\"", self.on_site, end_of(host), self.in_browser)
            }
        }
    }

    /// What the owner should know before Zerzura keeps these secrets from a folder.
    pub fn about_secrets(&self, folder: &str, names: &[String]) -> String {
        format!("\"{}\"\n{}\n\n{}", plain(folder), self.some_of(names), self.about_secrets)
    }

    /// What the owner should know before the files with these names are deleted.
    pub fn about_files(&self, names: &[String], have_comments: bool) -> String {
        let comments = if have_comments { format!("\n\n{}", self.about_comments) } else { String::new() };
        format!("{}\n\n{}{comments}", self.some_of(names), self.about_files)
    }

    /// One line for each, as far as they fit into a window.
    fn some_of(&self, names: &[String]) -> String {
        let mut lines: Vec<_> = names.iter().take(MOST_NAMES).map(|name| middle_out(name, LONGEST_PLACE).0).collect();
        lines.extend(names.len().checked_sub(MOST_NAMES).filter(|more| *more > 0).map(|more| format!("… (+{more})")));
        lines.join("\n")
    }
}

const LONGEST_WHAT: usize = 300;
const LONGEST_PLACE: usize = 80;
const LONGEST_NAME: usize = 40;
const MOST_PLACES: usize = 3;
const MOST_NAMES: usize = 12;

/// The end of a host tells whose it is, and what comes before can be made up by anybody. Hosts have no other letters
/// than those of one byte.
fn end_of(host: &str) -> String {
    match host.len().checked_sub(LONGEST_PLACE) {
        None | Some(0) => host.to_owned(),
        Some(more) => format!("…{}", host.get(more + 1..).unwrap_or_default()),
    }
}

/// One line of at most this many characters, and how many are missing in its middle.
fn middle_out(text: &str, most: usize) -> (String, usize) {
    let line: Vec<char> = one_line(text).chars().collect();
    if line.len() <= most {
        return (line.into_iter().collect(), 0);
    }
    let kept = most - 1;
    let (start, end) = (kept.div_ceil(2), kept / 2);
    let shown = line[..start].iter().chain(&['…']).chain(&line[line.len() - end..]).collect();
    (shown, line.len() - kept)
}

fn one_line(text: &str) -> String {
    plain(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether nobody can see this letter, not even as a space.
pub(crate) fn is_unseen(c: char) -> bool {
    !c.is_whitespace()
        && (c.is_control()
            || matches!(c,
                '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
                | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}'))
}

/// Without signs that nobody can see. Some of them turn the text around them, so it would read as something
/// else. Everything the user is asked goes through here. Lines stay lines.
pub fn plain(text: &str) -> String {
    let ends_line = |c: char| matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}');
    let lines = text.replace("\r\n", "\n");
    let lines = lines.split(ends_line).map(|line| {
        let seen = line.chars().filter(|c| !is_unseen(*c)).map(|c| if c.is_whitespace() { ' ' } else { c });
        seen.collect::<String>().trim_end().to_owned()
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_the_effect_the_button_and_the_window() {
        let request = Request { found: Some(Effect::Delete), what: "Hapus\npermanen", window: "Berkas", ..Request::default() };
        let text = Strings::of("id-ID").may_i(&request);
        assert_eq!(text, "Asisten ingin menghapus sesuatu.\n\n\"Hapus permanen\"\ndi \"Berkas\"\n\nIzinkan?");
        let request = Request { said: Some(Effect::Pay), ..Request::default() };
        assert_eq!(Strings::of("").may_i(&request), "Your assistant wants to pay or order something.\n\nAllow this?");
    }

    #[test]
    fn what_zerzura_sees_comes_before_what_the_assistant_says() {
        let both = |found, said| Strings::of("en").may_i(&Request { found: Some(found), said: Some(said), ..Request::default() });
        assert_eq!(
            both(Effect::Delete, Effect::Send),
            "Your assistant wants to delete something.\nYour assistant itself calls it: send something to other people.\n\nAllow this?"
        );
        assert_eq!(both(Effect::Pay, Effect::Pay), "Your assistant wants to pay or order something.\n\nAllow this?");
    }

    #[test]
    fn who_wants_the_screen_and_what_for_is_shown_as_a_quote() {
        let ask = |language, client, task, last_used: Option<u64>, goes_on_after: Option<u64>| {
            let time = |seconds: Option<u64>| seconds.map(Duration::from_secs);
            Strings::of(language).may_use_screen(client, task, time(last_used), time(goes_on_after))
        };
        assert_eq!(
            ask("en", Some("Helper\n\u{202e}One"), Some("enter  the invoices"), Some(3), None),
            "\"Helper One\" wants to use the mouse and the screen.\nIn its own words: \"enter the invoices\"\n\n\
             You seem to be using this computer right now.\n\nAllow this?"
        );
        assert_eq!(
            ask("id", None, None, None, None),
            "Asisten ingin memakai mouse dan layar.\n\nSebelumnya Anda tidak mengizinkannya.\n\nIzinkan?"
        );
        assert_eq!(
            ask("en", None, None, Some(26), Some(60)),
            "Your assistant wants to use the mouse and the screen.\n\nYou used this computer 26 seconds ago. \
             It goes on by itself once nobody has touched the mouse or the keyboard for 60 seconds.\n\nAllow this?"
        );
        let text = ask("id", Some(&"n".repeat(500)), Some(&"t".repeat(500)), Some(59), Some(60));
        assert!(text.chars().count() < 400, "{text}");
    }

    #[test]
    fn what_could_not_be_read_is_said() {
        let request = Request { unread: true, window: "Letter", ..Request::default() };
        assert_eq!(
            Strings::of("en").may_i(&request),
            "Your assistant wants to click or press something.\nZerzura could not read what is there, so it cannot tell what this step does.\n\n\
             in \"Letter\"\n\nAllow this?"
        );
    }

    #[test]
    fn long_text_loses_its_middle_and_says_how_much() {
        let what = format!("cmd /c {}& del /s C:\\important", "echo cleaning up ".repeat(60));
        let request = Request { found: Some(Effect::Install), what: &what, folder: "C:\\work", ..Request::default() };
        let text = Strings::of("en").may_i(&request);
        assert!(text.contains("\n\"cmd /c echo cleaning") && text.contains("& del /s C:\\important\"\n"), "{text}");
        assert!(text.contains(&format!("\n({} characters in the middle are not shown)", what.chars().count() - 299)), "{text}");
        assert!(text.contains("\nin the folder \"C:\\work\"") && text.chars().count() < 600, "{text}");
        assert_eq!(middle_out("abcdefghij", 10), ("abcdefghij".into(), 0));
        assert_eq!(middle_out("abcdefghijk", 6), ("abc…jk".into(), 6));
        assert_eq!(middle_out(&"é".repeat(11), 10).1, 2);
    }

    #[test]
    fn signs_that_turn_or_hide_text_are_not_shown() {
        assert_eq!(one_line("a\u{202e}b\u{200b} \t\n c\u{7}"), "ab c");
        // This would look like a PDF.
        assert_eq!(plain("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(plain("one\r\ntwo \u{2028}\tthree\u{e0041}\n"), "one\ntwo\n three\n");
        assert_eq!(plain("\u{200b}\u{3164}\u{2800}"), "");
        assert_eq!(plain("Résumé 你好 😀 – “ok”"), "Résumé 你好 😀 – “ok”");
    }
}
