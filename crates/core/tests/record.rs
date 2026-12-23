//! A window is recorded only while the user can see and stop it, and what was recorded is never lost or half written.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{NEVER, Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Desktop, rect, window};
use zerzura_core::platform::{Audience, Happening, MouseButton, Point, Press, UserFolder, WindowId};
use zerzura_core::presence::{Answer, State};
use zerzura_core::{Error, ErrorKind};

struct Studio {
    setup: Setup,
    session: String,
    dir: PathBuf,
}

impl Studio {
    fn new(setup: Setup) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("zerzura-record-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(dir.join("Videos")).unwrap();
        setup.desktop.change(|d| d.user_folders = vec![(UserFolder::Videos, dir.join("Videos"))]);
        Self { session: setup.open(), setup, dir }
    }
    fn bypass() -> Self {
        Self::new(Setup::new())
    }
    fn with(settings: Value) -> Self {
        Self::new(Setup::with(settings, Vec::new))
    }
    fn change<T>(&self, change: impl FnOnce(&mut Desktop) -> T) -> T {
        self.setup.desktop.change(change)
    }
    fn start(&self, more: Value) -> String {
        let mut args = json!({ "window_id": 1, "name": "lesson" });
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.setup.done(&self.session, "record_start", args).text
    }
    fn stop(&self) -> String {
        self.setup.done(&self.session, "record_stop", json!({})).text
    }
    fn refused(&self, args: Value) -> String {
        self.setup.refused(&self.session, "record_start", args)
    }
    /// What is in the folder for videos.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.dir.join("Videos/Zerzura")).into_iter().flatten();
        let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join("Videos/Zerzura").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
    fn data(&self, name: &str) -> Value {
        serde_json::from_str(&self.read(name)).unwrap()
    }
    /// Waits until the video shows what was changed before. A busy computer is behind.
    fn see(&self) {
        let new = || self.read("lesson.mp4.zerzura.part").matches('P').count();
        let goal = new() + 2;
        wait_for("new pictures", || new() >= goal);
    }
    fn is_saved(&self) -> bool {
        self.names() == ["lesson.json", "lesson.mp4"]
    }
    fn audience(&self) -> Arc<dyn Audience> {
        self.change(|d| d.audience.clone()).unwrap()
    }
    fn tell(&self, what: Happening) {
        self.tell_at(Instant::now(), what);
    }
    fn tell_at(&self, at: Instant, what: Happening) {
        self.audience().happened(at, what);
    }
    /// The events of a kind.
    fn events(&self, kind: &str) -> Vec<Value> {
        self.data("lesson.json")["events"].as_array().unwrap().iter().filter(|event| event["type"] == kind).cloned().collect()
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn pointer(x: i32, y: i32, over: bool) -> Happening {
    Happening::Pointer { at: Point { x, y }, over }
}

fn left(press: Press, x: i32, y: i32, over: bool) -> Happening {
    Happening::Button { button: MouseButton::Left, press, at: Point { x, y }, over }
}

fn ms(time: u64) {
    thread::sleep(Duration::from_millis(time));
}

#[test]
fn a_recording_goes_on_between_the_calls_and_gets_its_name_at_the_end() {
    let studio = Studio::bypass();
    let started = Instant::now();
    let text = studio.start(json!({}));
    assert!(text.contains("window 1 at 400x300") && text.contains("Videos/Zerzura/lesson.mp4"), "{text}");
    assert_eq!(studio.names(), ["lesson.mp4.zerzura.part"], "nothing looks complete before it is");
    ms(1000);
    studio.see();
    let text = studio.stop();
    let took = started.elapsed().as_secs_f64();
    assert!(text.contains("400x300") && text.contains("lesson.mp4") && text.contains("lesson.json"), "{text}");
    assert!(studio.is_saved(), "{:?}", studio.names());

    let video = studio.read("lesson.mp4");
    assert!(video.ends_with('.'), "the file was completed: {video}");
    // The window never changed, and there are 30 pictures a second all the same.
    let pictures = video.len() - 1;
    assert!((30..=(took * 30.0) as usize + 1).contains(&pictures), "{pictures} in {took} seconds");
    let data = studio.data("lesson.json");
    assert_eq!((&data["width"], &data["height"], &data["pictures"]), (&json!(400), &json!(300), &json!(pictures)));
    assert_eq!(data["video"], "lesson.mp4");
    assert_eq!((&data["screenScalePercent"], &data["pointerInVideo"]), (&json!(100), &json!(false)));
    assert_eq!(data["durationMs"].as_u64().unwrap(), pictures as u64 * 1000 / 30);

    let text = studio.setup.refused(&studio.session, "record_stop", json!({}));
    assert!(text.contains("Nothing is being recorded"), "{text}");
}

#[test]
fn pointer_clicks_and_typing_are_told_by_the_time_and_place_of_the_video() {
    let studio = Studio::bypass();
    studio.change(|d| d.windows[0].bounds = rect(100, 50, 400, 300));
    studio.start(json!({}));
    studio.tell(pointer(110, 60, true));
    ms(50);
    studio.tell(left(Press::Down, 200, 150, true));
    studio.tell(left(Press::Up, 201, 150, true));
    // In half the size, the video shows it twice as large.
    studio.change(|d| d.windows[0].bounds = rect(1000, 500, 200, 150));
    studio.see();
    let now = Instant::now();
    studio.tell_at(now, pointer(1100, 575, true));
    studio.tell_at(now, Happening::Wheel { vertical: -120, horizontal: 0, at: Point { x: 1100, y: 575 }, over: true });
    studio.tell_at(now, Happening::Wheel { vertical: -60, horizontal: 0, at: Point { x: 1100, y: 575 }, over: true });
    for _ in 0..20 {
        studio.tell_at(now, Happening::Typing);
    }
    ms(50);
    // What lies there now is another program.
    studio.tell(pointer(1101, 575, false));
    studio.tell(pointer(1102, 575, false));
    studio.tell(left(Press::Down, 1102, 575, false));
    studio.tell(left(Press::Up, 1102, 575, false));
    studio.tell(Happening::Wheel { vertical: 120, horizontal: 0, at: Point { x: 1102, y: 575 }, over: false });
    studio.see();
    studio.stop();

    let place = |event: &Value| (event["x"].as_i64().unwrap(), event["y"].as_i64().unwrap());
    let all = |kind: &str| studio.events(kind).iter().map(place).collect::<Vec<_>>();
    assert_eq!(all("move"), [(10, 10), (201, 151)]);
    assert_eq!((all("down"), all("up")), (vec![(100, 100)], vec![(101, 100)]));
    assert_eq!(studio.events("down")[0]["button"], "left");
    let wheel = studio.events("wheel");
    assert_eq!((wheel.len(), &wheel[0]["vertical"]), (1, &json!(-1.5)), "{wheel:?}");
    assert_eq!((studio.events("typing").len(), studio.events("leave").len()), (1, 1));
    let windows = studio.events("window");
    assert_eq!(windows.len(), 2);
    assert!(windows[0]["t"].as_u64().unwrap() < 100, "{windows:?}");
    assert_eq!(windows[1]["onScreen"], json!({ "x": 1000, "y": 500, "width": 200, "height": 150 }));
    assert_eq!(windows[1]["inVideo"], json!({ "x": 0, "y": 0, "width": 400, "height": 300 }));
    let data = studio.data("lesson.json");
    let times: Vec<_> = data["events"].as_array().unwrap().iter().map(|event| event["t"].as_u64().unwrap()).collect();
    assert!(times.is_sorted() && *times.last().unwrap() <= data["durationMs"].as_u64().unwrap() + 40, "{times:?}");
    assert!(!data.to_string().contains("key"), "nobody learns what was typed");
}

#[test]
fn the_way_of_the_pointer_is_thinned_out_but_ends_where_it_ended() {
    let studio = Studio::bypass();
    studio.tell_before_the_first_picture();
    let started = Instant::now();
    for x in 1..=1000 {
        studio.tell_at(started + Duration::from_micros(500) * x, pointer(x as i32 % 400, 7, true));
    }
    studio.stop();
    let moves = studio.events("move");
    assert!((29..=34).contains(&moves.len()), "{}", moves.len());
    let first = &studio.events("window")[0]["t"];
    assert_eq!((&moves[0]["x"], &moves[0]["t"]), (&json!(33), first), "where it was when the recording began");
    assert_eq!(moves.last().unwrap()["x"], 1000 % 400);
}

#[test]
fn where_the_pointer_was_last_is_told() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(50);
    studio.tell(pointer(5, 5, true));
    studio.tell(pointer(6, 6, true));
    studio.stop();
    assert_eq!(studio.events("move").last().unwrap()["x"], 6);
}

impl Studio {
    fn tell_before_the_first_picture(&self) {
        self.change(|d| d.nothing_to_record = true);
        thread::scope(|scope| {
            scope.spawn(|| self.start(json!({})));
            wait_for("the audience", || self.change(|d| d.audience.is_some()));
            self.tell(pointer(33, 44, true));
            self.change(|d| d.nothing_to_record = false);
        });
    }
}

#[test]
fn a_drag_out_of_the_window_is_followed_to_its_end() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(40);
    studio.tell(left(Press::Down, 390, 100, true));
    studio.tell(pointer(500, 100, false));
    ms(60);
    studio.tell(left(Press::Up, 501, 100, false));
    studio.tell(pointer(502, 100, false));
    studio.stop();
    assert_eq!(studio.events("move")[0]["x"], 500);
    assert_eq!(studio.events("up")[0]["x"], 501);
    assert_eq!(studio.events("leave").len(), 1);
}

#[test]
fn only_one_recording_at_a_time_and_only_its_own_session_ends_it() {
    let studio = Studio::bypass();
    let other = studio.setup.open();
    studio.start(json!({}));
    let text = studio.setup.refused(&other, "record_start", json!({ "window_id": 2 }));
    assert!(text.contains("Another session is recording"), "{text}");
    assert!(studio.refused(json!({ "window_id": 2 })).contains("already recording"));
    let text = studio.setup.refused(&other, "record_stop", json!({}));
    assert!(text.starts_with("DENIED") && text.contains("another session"), "{text}");
    assert_eq!(studio.names(), ["lesson.mp4.zerzura.part"], "it goes on");
    studio.stop();
    // As soon as one has ended, the next one can start.
    for number in 0..3 {
        let args = json!({ "window_id": 2, "name": format!("other {number}") });
        studio.setup.done(&other, "record_start", args);
        studio.setup.done(&other, "record_stop", json!({}));
    }
}

#[test]
fn the_stop_button_stays_for_as_long_as_the_recording() {
    let studio = Studio::with(json!({ "buttonSeconds": 0.05 }));
    studio.start(json!({}));
    ms(300);
    studio.setup.done(&studio.session, "desktop_release", json!({}));
    ms(200);
    assert_eq!(studio.setup.user.shown().last(), Some(&State::Holding));
    studio.stop();
    wait_for("the button to go", || studio.setup.user.shown().last() == Some(&State::Done));
}

#[test]
fn without_a_stop_button_nothing_is_recorded() {
    let studio = Studio::bypass();
    studio.setup.user.set_broken(true);
    assert!(studio.refused(json!({ "window_id": 1 })).contains("stop button"));
    assert!(studio.names().is_empty());

    studio.setup.user.set_broken(false);
    studio.start(json!({}));
    ms(100);
    studio.setup.user.set_broken(true);
    let seen = studio.read("lesson.mp4.zerzura.part").len();
    wait_for("the end", || studio.is_saved());
    let video = studio.read("lesson.mp4");
    assert!(video.len() <= seen + 3, "pictures were taken without a button: {seen} {video}");
    let text = studio.stop();
    assert!(text.contains("already ended") && text.contains("stop button"), "{text}");
}

#[test]
fn a_button_that_comes_back_at_once_ends_nothing() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(100);
    // Each time counts by itself.
    for _ in 0..2 {
        studio.setup.user.set_broken(true);
        ms(150);
        studio.setup.user.set_broken(false);
        ms(500);
    }
    let text = studio.stop();
    assert!(!text.contains("already"), "{text}");
    // The time without a button shows the picture from before.
    assert!(studio.read("lesson.mp4").contains("rrr"), "{}", studio.read("lesson.mp4"));
}

#[test]
fn stop_ends_the_recording_at_once_and_saves_it() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(200);
    let pressed = Instant::now();
    studio.setup.user.press_stop();
    wait_for("the file", || studio.is_saved());
    assert!(pressed.elapsed() < Duration::from_millis(500), "{:?}", pressed.elapsed());
    assert!(studio.read("lesson.mp4").ends_with('.'));
    // It is told to stop, so this is how it hears where the video is.
    let text = studio.setup.refused(&studio.session, "desktop_list_windows", json!({}));
    assert!(text.contains("pressed Stop") && text.contains("saved: ") && text.contains("lesson.mp4"), "{text}");
}

#[test]
fn a_stopped_session_hears_of_its_recording_also_while_that_is_being_saved() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| d.finish_pause = Duration::from_millis(300));
    studio.setup.user.press_stop();
    assert!(studio.setup.refused(&studio.session, "record_stop", json!({})).contains("lesson.mp4"));

    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| d.recording_breaks = Some("finish"));
    studio.setup.user.press_stop();
    let text = studio.setup.refused(&studio.session, "record_stop", json!({}));
    assert!(text.contains("was not saved: ") && text.contains("lesson.mp4.zerzura.part"), "{text}");
}

#[test]
fn a_stopped_session_hears_nothing_of_the_recording_of_another() {
    let studio = Studio::bypass();
    let other = studio.setup.open();
    studio.setup.done(&other, "desktop_list_windows", json!({}));
    studio.start(json!({}));
    studio.change(|d| d.windows.retain(|window| window.id != WindowId(1)));
    wait_for("the file", || studio.is_saved());
    studio.setup.user.press_stop();
    let text = studio.setup.refused(&other, "desktop_list_windows", json!({}));
    assert!(text.contains("pressed Stop") && !text.contains("recording"), "{text}");
    let text = studio.setup.refused(&studio.session, "desktop_list_windows", json!({}));
    assert!(text.contains("The recording was saved: "), "{text}");
}

#[test]
fn a_recording_whose_start_was_cancelled_is_not_kept_secret() {
    let studio = Studio::bypass();
    studio.change(|d| d.picture_pause = Duration::from_millis(500));
    thread::scope(|scope| {
        let start = scope.spawn(|| {
            let args = json!({ "window_id": 1, "name": "lesson" });
            studio.setup.call_as("one".into(), &studio.session, "record_start", args)
        });
        wait_for("the file", || studio.names() == ["lesson.mp4.zerzura.part"]);
        let cancel = json!({ "method": "notifications/cancelled", "params": { "requestId": "one" } });
        assert_eq!(studio.setup.post(&studio.session, cancel).status, 202);
        let text = start.join().unwrap().text;
        assert!(text.contains("Cancelled"), "{text}");
    });
    wait_for("the end", || studio.is_saved());
    let text = studio.stop();
    assert!(text.contains("already ended, because the call that started it was cancelled") && text.contains("lesson.mp4"), "{text}");
}

#[test]
fn a_mistake_in_the_recorder_does_not_take_the_video_with_it() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(100);
    studio.change(|d| d.recording_breaks = Some("picture"));
    wait_for("the end", || studio.is_saved());
    let text = studio.stop();
    assert!(text.contains("ended early: Something went wrong") && text.contains("lesson.mp4"), "{text}");
    assert!(studio.read("lesson.mp4").ends_with('.'));

    studio.start(json!({ "name": "second" }));
    studio.change(|d| d.recording_breaks = Some("finish"));
    let text = studio.setup.refused(&studio.session, "record_stop", json!({}));
    assert!(text.contains("Something went wrong") && text.contains("What is left") && text.contains("second.mp4.zerzura.part"), "{text}");

    studio.change(|d| d.recording_breaks = Some("open"));
    assert!(studio.refused(json!({ "window_id": 1 })).contains("Something went wrong"));
    studio.start(json!({ "name": "third" }));
    studio.stop();
}

#[test]
fn the_button_goes_with_the_recording_when_the_session_is_gone_already() {
    // By default it stays for this long after the last call.
    let studio = Studio::with(json!({ "buttonSeconds": 60 }));
    studio.start(json!({}));
    studio.change(|d| d.finish_pause = Duration::from_millis(300));
    studio.setup.close(&studio.session);
    ms(100);
    assert_eq!(studio.setup.user.shown().last(), Some(&State::Holding), "while it is being saved");
    wait_for("the button to go", || studio.setup.user.shown().last() == Some(&State::Done));
    assert!(studio.is_saved(), "{:?}", studio.names());
}

#[test]
fn a_recording_is_saved_when_its_session_or_the_program_ends() {
    let mut studio = Studio::bypass();
    studio.start(json!({}));
    studio.setup.close(&studio.session);
    wait_for("the file", || studio.is_saved());

    studio.session = studio.setup.open();
    studio.start(json!({ "name": "last" }));
    studio.change(|d| d.finish_pause = Duration::from_millis(300));
    studio.setup.restart();
    assert!(studio.names().contains(&"last.mp4".into()) && studio.names().contains(&"last.json".into()), "{:?}", studio.names());
}

#[test]
fn the_system_can_wait_for_a_recording_before_it_ends_the_program() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| d.finish_pause = Duration::from_millis(300));
    studio.audience().leave();
    assert!(studio.is_saved(), "{:?}", studio.names());
    // For when the user keeps it from ending after all.
    let text = studio.stop();
    assert!(text.contains("Zerzura is ending") && text.contains("lesson.mp4"), "{text}");
}

#[test]
fn a_quiet_session_does_not_record_forever() {
    let studio = Studio::with(json!({ "idleMinutes": 0.4 / 60.0 }));
    studio.start(json!({}));
    wait_for("the end", || studio.is_saved());
    assert!(studio.stop().contains("quiet for too long"));
}

#[test]
fn work_counts_as_not_quiet() {
    let studio = Studio::with(json!({ "idleMinutes": 0.4 / 60.0 }));
    studio.start(json!({}));
    let wait = json!({ "text": NEVER, "timeout_ms": 900, "window_id": 1 });
    studio.setup.refused(&studio.session, "desktop_wait", wait);
    assert_eq!(studio.names(), ["lesson.mp4.zerzura.part"]);
    studio.stop();
}

#[test]
fn a_full_disk_ends_the_recording_while_there_is_room_to_save_it() {
    let studio = Studio::bypass();
    studio.change(|d| d.free_space = Some(999_999_999));
    assert!(studio.refused(json!({ "window_id": 1 })).contains("less than 1 GB"));
    assert!(studio.names().is_empty());
    studio.change(|d| d.free_space = Some(1_000_000_000));
    studio.start(json!({}));
    ms(100);
    studio.change(|d| d.free_space = Some(999_999_999));
    wait_for("the end", || studio.is_saved());
    assert!(studio.stop().contains("less than 1 GB"));
}

#[test]
fn a_closed_window_ends_the_recording_and_a_minimized_one_does_not() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| d.windows[0].minimized = true);
    studio.see();
    assert_eq!(studio.names(), ["lesson.mp4.zerzura.part"]);
    studio.change(|d| d.windows[0].minimized = false);
    studio.see();
    studio.change(|d| drop(d.windows.remove(0)));
    wait_for("the end", || studio.is_saved());
    let text = studio.stop();
    assert!(text.contains("already ended, because the window was closed") && text.contains("lesson.mp4"), "{text}");
    assert_eq!((studio.events("minimized").len(), studio.events("window").len()), (1, 2));
}

#[test]
fn the_end_of_an_older_recording_is_not_mixed_up_with_the_next_one() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| drop(d.windows.remove(0)));
    wait_for("the end", || studio.is_saved());
    // Nobody asked about that one.
    let next = json!({ "window_id": 2, "name": "next" });
    wait_for("its place", || !studio.setup.call(&studio.session, "record_start", next.clone()).is_error);
    let text = studio.stop();
    assert!(text.contains("next.mp4") && !text.contains("already"), "{text}");
}

#[test]
fn what_was_recorded_before_a_failure_is_saved() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(100);
    studio.change(|d| d.recording_fails = Some(Error::new(ErrorKind::Failed, "The video chip is gone.")));
    wait_for("the end", || studio.is_saved());
    let text = studio.stop();
    assert!(text.contains("ended early: The video chip is gone.") && text.contains("lesson.mp4"), "{text}");
}

#[test]
fn what_cannot_be_completed_is_named_and_kept() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    ms(100);
    studio.change(|d| d.finish_pause = Duration::from_millis(1500));
    thread::scope(|scope| {
        let stop = scope.spawn(|| studio.setup.refused(&studio.session, "record_stop", json!({})));
        wait_for("the last picture", || {
            let seen = studio.read("lesson.mp4.zerzura.part").len();
            ms(300);
            studio.read("lesson.mp4.zerzura.part").len() == seen
        });
        studio.change(|d| d.recording_fails = Some(Error::new(ErrorKind::Failed, "The disk is gone.")));
        let text = stop.join().unwrap();
        assert!(text.contains("The disk is gone.") && text.contains("lesson.mp4.zerzura.part"), "{text}");
    });
    assert_eq!(studio.names(), ["lesson.mp4.zerzura.part"]);
    let text = studio.start(json!({ "name": "again" }));
    assert!(text.contains("1 earlier recordings") && text.contains("lesson.mp4.zerzura.part"), "{text}");
    studio.stop();
    assert_eq!(studio.names(), ["again.json", "again.mp4", "lesson.mp4.zerzura.part"], "what was cut off is left alone");
}

#[test]
fn a_computer_that_cannot_keep_up_leaves_time_out_and_says_so() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| d.picture_pause = Duration::from_millis(2700));
    wait_for("the slow picture", || {
        let seen = studio.read("lesson.mp4.zerzura.part").len();
        ms(200);
        studio.read("lesson.mp4.zerzura.part").len() == seen
    });
    studio.change(|d| d.picture_pause = Duration::ZERO);
    ms(3000);
    let text = studio.stop();
    assert!(text.contains("seconds are missing"), "{text}");
    assert!(studio.read("lesson.mp4").matches('r').count() < 30, "{}", studio.read("lesson.mp4"));
    assert!(studio.data("lesson.json")["skippedMs"].as_u64().unwrap() > 1500);
}

#[test]
fn nothing_is_ever_replaced() {
    let studio = Studio::bypass();
    let folder = studio.dir.join("Videos/Zerzura");
    fs::create_dir_all(&folder).unwrap();
    for name in ["lesson.mp4", "lesson 2.json"] {
        fs::write(folder.join(name), "old").unwrap();
    }
    assert!(studio.start(json!({})).contains("lesson 3.mp4"));
    // Somebody takes one of the two names meanwhile.
    fs::write(folder.join("lesson 3.json"), "old").unwrap();
    let text = studio.stop();
    assert!(text.contains("lesson 4.mp4") && text.contains("lesson 4.json"), "{text}");
    assert_eq!(studio.names(), ["lesson 2.json", "lesson 3.json", "lesson 4.json", "lesson 4.mp4", "lesson.mp4"]);
    for name in ["lesson.mp4", "lesson 2.json", "lesson 3.json"] {
        assert_eq!(studio.read(name), "old");
    }
    assert_eq!(studio.data("lesson 4.json")["video"], "lesson 4.mp4");
}

#[test]
fn a_name_that_is_taken_at_the_last_moment_is_left_alone() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    // For a moment, a virus scanner has the new file open.
    studio.change(|d| d.busy = usize::MAX);
    let text = thread::scope(|scope| {
        let stop = scope.spawn(|| studio.stop());
        wait_for("the complete file", || studio.read("lesson.mp4.zerzura.part").ends_with('.'));
        fs::write(studio.dir.join("Videos/Zerzura/lesson.mp4"), "old").unwrap();
        studio.change(|d| d.busy = 0);
        stop.join().unwrap()
    });
    assert!(text.contains("lesson 2.mp4") && text.contains("lesson 2.json"), "{text}");
    assert_eq!(studio.names(), ["lesson 2.json", "lesson 2.mp4", "lesson.mp4"]);
    assert_eq!(studio.read("lesson.mp4"), "old");
}

#[test]
fn an_unfinished_file_of_somebody_else_is_left_alone() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    fs::write(studio.dir.join("Videos/Zerzura/lesson.json.zerzura.part"), "old").unwrap();
    let text = studio.stop();
    assert!(text.contains("lesson 2.mp4") && text.contains("lesson 2.json"), "{text}");
    assert_eq!(studio.names(), ["lesson 2.json", "lesson 2.mp4", "lesson.json.zerzura.part"]);
    assert_eq!(studio.read("lesson.json.zerzura.part"), "old");
}

#[test]
fn the_video_is_kept_when_only_its_data_cannot_be_saved() {
    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.change(|d| d.no_name_for = Some("json"));
    let text = studio.stop();
    assert!(text.contains("lesson.mp4") && text.contains("clicks could not be saved"), "{text}");
    assert_eq!(studio.names(), ["lesson.mp4"]);
}

#[test]
fn the_name_comes_from_the_window_when_none_is_given() {
    let studio = Studio::bypass();
    studio.setup.done(&studio.session, "record_start", json!({ "app": "editor" }));
    studio.stop();
    assert_eq!(studio.names(), ["Letter 2026-01-31 09.05.json", "Letter 2026-01-31 09.05.mp4"]);
    studio.start(json!({ "name": "Lesson.MP4", "folder": studio.dir.join("new/deep") }));
    studio.stop();
    assert!(studio.dir.join("new/deep/Lesson.mp4").is_file());
}

#[test]
fn what_must_not_be_recorded_is_refused_before_anything_is_made() {
    let studio = Studio::bypass();
    studio.change(|d| {
        let mut admin = window(3, "admin.exe", "Admin", rect(0, 0, 400, 300));
        admin.elevated = true;
        let mut minimized = window(4, "mail.exe", "Mail", rect(0, 0, 400, 300));
        minimized.minimized = true;
        d.windows.extend([
            admin,
            minimized,
            window(5, "zerzura.exe", "Stop", rect(0, 0, 400, 300)),
            window(6, "tiny.exe", "Tiny", rect(0, 0, 50, 50)),
        ]);
        d.own = vec![WindowId(5)];
    });
    for (id, reason) in [(3, "administrator"), (4, "minimized"), (5, "belongs to Zerzura"), (6, "too small"), (99, "not open")] {
        let text = studio.refused(json!({ "window_id": id }));
        assert!(text.contains(reason), "{text}");
    }
    assert!(studio.refused(json!({})).contains("window_id or app"));
    assert!(studio.refused(json!({ "window_id": 1, "name": "../x" })).contains("name must be"));
    assert!(studio.refused(json!({ "window_id": 1, "folder": studio.setup.dir })).contains("belongs to Zerzura"));
    assert!(studio.refused(json!({ "window_id": 1, "folder": studio.setup.dir.join("new") })).contains("belongs to Zerzura"));
    assert!(studio.names().is_empty() && !studio.setup.dir.join("new").exists());
    // None of them blocks the next one.
    studio.start(json!({}));
    studio.stop();
}

#[test]
fn a_recording_is_no_step_of_a_batch_or_a_recipe() {
    let studio = Studio::bypass();
    for tool in ["record_start", "record_stop"] {
        let step = if tool == "record_start" { json!({ "tool": tool, "app": "editor" }) } else { json!({ "tool": tool }) };
        let text = studio.setup.refused(&studio.session, "desktop_batch", json!({ "steps": [step] }));
        assert!(text.contains("does not work in a batch"), "{text}");
        let recipe = json!({ "name": "lesson", "about": "A lesson", "app": "editor", "steps": [step] });
        let text = studio.setup.refused(&studio.session, "recipe_save", recipe);
        assert!(text.contains("does not work in a recipe"), "{text}");
    }
    assert!(studio.names().is_empty());
}

#[test]
fn a_start_that_waits_for_the_window_can_be_stopped() {
    let studio = Studio::bypass();
    studio.change(|d| {
        d.nothing_to_record = true;
        d.windows.push(window(6, "tiny.exe", "Tiny", rect(0, 0, 50, 50)));
    });
    let call = studio.setup.start(&studio.session, "record_start", json!({ "window_id": 1 }));
    wait_for("the start", || studio.change(|d| d.audience.is_some()));
    drop(call);
    studio.change(|d| d.audience = None);
    // The place is free again.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !studio.refused(json!({ "window_id": 6 })).contains("too small") {
        assert!(Instant::now() < deadline);
    }
    assert!(studio.names().is_empty());
}

#[test]
fn in_safe_mode_the_user_is_asked_what_may_be_recorded() {
    let studio = Studio::new(Setup::safe());
    studio.setup.user.answer(Answer::Choice { choice: "Don't allow".into(), text: None });
    let text = studio.refused(json!({ "window_id": 1 }));
    assert!(text.contains("did not allow"), "{text}");
    assert!(studio.names().is_empty() && !studio.dir.join("Videos/Zerzura").exists());
    let asked = &studio.setup.user.questions()[0].text;
    assert!(
        asked.contains("record this window as a video") && asked.contains("saved") && asked.contains("\"editor.exe: Letter\""),
        "{asked}"
    );

    studio.change(|d| d.nothing_to_record = false);
    // By the time of the answer, the user can no longer stop it.
    thread::scope(|scope| {
        let start = scope.spawn(|| studio.refused(json!({ "window_id": 1 })));
        wait_for("the question", || studio.setup.user.questions().len() == 2);
        studio.setup.user.set_broken(true);
        studio.setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        assert!(start.join().unwrap().contains("stop button"));
    });
    assert!(!studio.dir.join("Videos/Zerzura").exists());

    studio.setup.user.set_broken(false);
    studio.setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
    studio.start(json!({}));
    studio.stop();
    assert_eq!(studio.setup.user.questions().len(), 3);

    let studio = Studio::bypass();
    studio.start(json!({}));
    studio.stop();
    assert!(studio.setup.user.questions().is_empty());
}

#[test]
fn a_title_that_changes_by_itself_does_not_undo_the_yes() {
    let studio = Studio::new(Setup::safe());
    studio.change(|d| d.nothing_to_record = false);
    thread::scope(|scope| {
        let start = scope.spawn(|| studio.start(json!({})));
        wait_for("the question", || studio.setup.user.questions().len() == 1);
        studio.change(|d| d.windows[0].title = "(1) Letter".into());
        studio.setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        start.join().unwrap();
    });
    studio.stop();
    assert_eq!(studio.names().iter().filter(|name| name.ends_with(".mp4")).count(), 1);
}

#[test]
fn a_yes_is_for_the_program_that_the_user_was_asked_about() {
    let studio = Studio::new(Setup::safe());
    studio.change(|d| d.windows[0].title = " ".into());
    thread::scope(|scope| {
        let start = scope.spawn(|| studio.refused(json!({ "window_id": 1 })));
        wait_for("the question", || studio.setup.user.questions().len() == 1);
        let asked = &studio.setup.user.questions()[0].text;
        assert!(asked.contains("\"editor.exe\""), "a window without a title: {asked}");
        // To the user it looks the same.
        studio.change(|d| d.windows[0].pid += 1);
        studio.setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        let text = start.join().unwrap();
        assert!(text.contains("Another program is behind this window number"), "{text}");
    });
    assert!(!studio.dir.join("Videos/Zerzura").exists());

    // At any moment between the first look and the beginning.
    let studio = Studio::bypass();
    let refused = |look: usize| {
        studio.change(|d| {
            let from = d.looks;
            d.on_look = Some(Box::new(move |d, looks| {
                if looks == from + look {
                    d.windows[0].pid += 1;
                }
            }));
        });
        let called = studio.setup.call(&studio.session, "record_start", json!({ "window_id": 1 }));
        if called.is_error {
            assert!(called.text.contains("Another program is behind"), "{}", called.text);
        } else {
            studio.stop();
        }
        called.is_error
    };
    assert!((1..8).any(refused));
}

#[test]
fn a_closed_folder_and_another_computer_come_before_the_question() {
    let studio = Studio::new(Setup::safe());
    let text = studio.refused(json!({ "window_id": 1, "folder": studio.setup.dir }));
    assert!(text.contains("belongs to Zerzura") && studio.setup.user.questions().is_empty(), "{text}");

    // Here these are ordinary folders with strange names.
    for name in [r"\\nas\share", r"\\evil\share"] {
        fs::create_dir(studio.dir.join(name)).unwrap();
    }
    let away = studio.dir.join("away");
    symlink(r"\\nas\share", &away).unwrap();
    thread::scope(|scope| {
        let start = scope.spawn(|| studio.refused(json!({ "window_id": 1, "folder": away })));
        wait_for("the first question", || studio.setup.user.questions().len() == 1);
        assert!(studio.setup.user.questions()[0].text.contains("another computer"));
        studio.setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        wait_for("the second question", || studio.setup.user.questions().len() == 2);
        fs::remove_file(&away).unwrap();
        symlink(r"\\evil\share", &away).unwrap();
        studio.setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        let text = start.join().unwrap();
        assert!(text.contains("leads somewhere else"), "{text}");
    });
    for name in [r"\\nas\share", r"\\evil\share"] {
        assert_eq!(fs::read_dir(studio.dir.join(name)).unwrap().count(), 0);
    }
}

#[test]
fn the_log_tells_that_it_was_recorded_but_not_what() {
    let studio = Studio::bypass();
    studio.setup.done(&studio.session, "record_start", json!({ "window_id": 1 }));
    ms(50);
    studio.stop();
    studio.start(json!({}));
    studio.change(|d| d.windows.clear());
    let events =
        |name: &str| studio.setup.log().iter().filter(|entry| entry["event"] == name).map(|entry| entry["why"].clone()).collect::<Vec<_>>();
    wait_for("the end", || events("recording-ended").len() == 2);
    assert_eq!(events("recording-started").len(), 2);
    assert_eq!(events("recording-ended"), ["asked", "window-closed"]);
    let text = json!(studio.setup.log()).to_string();
    for secret in ["Letter", "Videos", "mp4", "editor"] {
        assert!(!text.contains(secret), "{text}");
    }
}
