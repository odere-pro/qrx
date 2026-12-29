use qrcode::EcLevel;
use qrx::control::State;
use qrx::link::{FileStatus, SILENCE, symbol_size_for};
use qrx::offer::{Offer, Picks, Standing, standing};
use qrx::protocol::{Code, Facts, Kind, Sees, Shows, classify};
use qrx::render::capacity;
use qrx::session::{Look, Session, Settings};
use qrx::verify::verify;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::{TempDir, tempdir};

const TICK: Duration = Duration::from_millis(100);

fn session(own: u32, out: &Path, accept_new: bool) -> Session {
    Session::new(Settings {
        own,
        out: out.to_path_buf(),
        symbol_size: symbol_size_for(capacity(10, EcLevel::L).unwrap()).unwrap(),
        max_bytes: 1 << 26,
        accept_new,
    })
}

struct Room {
    a: Session,
    b: Session,
    a_out: TempDir,
    b_out: TempDir,
    now: Duration,
    loss: f64,
    batch_codes: u64,
    rng: StdRng,
}

impl Room {
    fn new(accept_new: bool) -> Room {
        let (a_out, b_out) = (tempdir().unwrap(), tempdir().unwrap());
        Room {
            a: session(1, a_out.path(), accept_new),
            b: session(2, b_out.path(), accept_new),
            a_out,
            b_out,
            now: Duration::ZERO,
            loss: 0.0,
            batch_codes: 0,
            rng: StdRng::seed_from_u64(3),
        }
    }

    fn step(&mut self) {
        self.now += TICK;
        let codes = [&mut self.a, &mut self.b].map(|side| {
            side.tick(self.now);
            let (data, system) = side.codes();
            data.into_iter().chain([system]).collect::<Vec<_>>()
        });
        self.batch_codes += codes
            .iter()
            .flatten()
            .filter(|code| matches!(classify(code, 0), Code::Data(frame) if matches!(frame.object.kind, Kind::Batch { .. })))
            .count() as u64;
        let [from_a, from_b] = codes.map(|codes| codes.into_iter().filter(|_| !self.rng.random_bool(self.loss)).collect::<Vec<_>>());
        self.b.read(&from_a, false, self.now).unwrap();
        self.a.read(&from_b, false, self.now).unwrap();
    }

    fn until(&mut self, what: &str, done: impl Fn(&Room) -> bool) {
        for _ in 0..20_000 {
            if done(self) {
                return;
            }
            self.step();
        }
        panic!("{what}: not reached; a {:?} {:?}; b {:?} {:?}", self.a.sending(), self.a.notes(), self.b.receiving(), self.b.notes());
    }

    fn settle(&mut self) {
        self.until("both sides settled", |room| room.a.is_settled() && room.b.is_settled());
    }
}

fn folder(name: &str, files: &[(&str, usize)]) -> (TempDir, PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().join(name);
    fs::create_dir(&root).unwrap();
    for (index, (path, len)) in files.iter().enumerate() {
        let mut data = vec![0; *len];
        StdRng::seed_from_u64(index as u64 + 1).fill(&mut data[..]);
        fs::write(root.join(path), data).unwrap();
    }
    (dir, root)
}

fn offer(path: &Path) -> Offer {
    Offer::build(&[path.to_path_buf()]).unwrap()
}

fn assert_same(source: &Path, out: &Path) {
    let report = verify(source, &out.join(source.file_name().unwrap())).unwrap();
    assert!(report.ok, "{}", report.render());
}

fn sent(room: &Room) -> Vec<FileStatus> {
    room.a.sending().unwrap().statuses.clone()
}

fn received(room: &Room) -> Vec<FileStatus> {
    room.b.receiving().unwrap().statuses.clone()
}

#[test]
fn both_sides_send_at_once_and_every_file_has_a_status() {
    use FileStatus::*;
    let (_x, left) = folder("left", &[("a", 200_000), ("b", 200_000)]);
    let (_y, right) = folder("right", &[("c", 30_000)]);
    let mut room = Room::new(true);
    room.loss = 0.2;
    room.a.offer(offer(&left)).unwrap();
    room.b.offer(offer(&right)).unwrap();
    assert_eq!((sent(&room), room.a.state()), (vec![Offered; 3], State::InProgress));

    room.until("the first batch", |room| room.b.receiving().is_some_and(|pane| pane.flow.held > 20 && pane.statuses[1] == Moving));
    assert_eq!(received(&room), [Moving, Moving, Waiting]);
    assert_eq!(sent(&room), [Moving, Moving, Waiting]);
    room.until("the second batch", |room| {
        room.a.sending().unwrap().statuses[2] == Moving && room.b.receiving().is_some_and(|pane| pane.flow.held > 20)
    });
    assert_eq!(sent(&room), [Done, Done, Moving]);
    assert_eq!(received(&room), [Done, Done, Moving]);
    assert!((50..100).contains(&room.b.receiving().unwrap().percent()), "{}", room.b.receiving().unwrap().percent());

    room.settle();
    assert_eq!((sent(&room), received(&room)), (vec![Done; 3], vec![Done; 3]));
    assert_eq!((room.a.state(), room.b.state()), (State::Finished, State::Finished));
    assert_eq!((room.a.sending().unwrap().percent(), room.a.exit_code(), room.b.exit_code()), (100, 0, 0));
    assert_same(&left, room.b_out.path());
    assert_same(&right, room.a_out.path());
}

fn logged(side: &Session) -> Vec<String> {
    side.log().last(usize::MAX).map(|entry| entry.text.clone()).collect()
}

fn assert_in_order(lines: &[String], expected: &[&str]) {
    let mut left = lines.iter();
    for start in expected {
        assert!(left.any(|line| line.starts_with(start)), "{start:?} is not in its place in {lines:#?}");
    }
}

#[test]
fn the_log_tells_each_step_with_progress_speed_and_time() {
    let (_x, root) = folder("d", &[("a", 200_000), ("b", 200_000), ("c", 100)]);
    let mut room = Room::new(true);
    room.a.offer(offer(&root)).unwrap();
    room.settle();
    assert_in_order(
        &logged(&room.a),
        &["connected", "↑ sending the file list, ", "↑ sending 4 entries, 390.7 KB", "↑ sent d (0 B)", "↑ sent d/a (195.3 KB)", "↑ finished: sent 4"],
    );
    assert_in_order(
        &logged(&room.b),
        &["connected", "↓ receiving 4 entries, 390.7 KB", "↓ saved d/a (195.3 KB)", "↓ finished: saved 4"],
    );
    for side in [&room.a, &room.b] {
        let progress: Vec<String> = logged(side).into_iter().filter(|line| line.contains('%') && line.contains(" left")).collect();
        assert!(progress.len() > 5 && progress[0].contains("KB/390.7 KB") && progress[0].contains("/4 entries"), "{progress:#?}");
        assert!(progress.iter().all(|line| line.contains("KB/s")), "{progress:#?}");
    }

    room.a.offer(offer(&root)).unwrap();
    room.until("the second offer", |room| room.a.sending().unwrap().is_over && room.b.is_settled());
    assert_eq!(logged(&room.a).last().unwrap(), "↑ finished: sent 0, already there 4");
    assert_eq!(logged(&room.b).last().unwrap(), "↓ finished: saved 0, already here 4");
}

#[test]
fn a_long_list_shows_its_progress_on_both_sides() {
    let names: Vec<String> = (0..300).map(|index| format!("file-{index}")).collect();
    let files: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 10)).collect();
    let (_x, root) = folder("d", &files);
    let mut room = Room::new(false);
    room.a.offer(offer(&root)).unwrap();
    assert_eq!((room.a.list_out(), room.b.list_in()), (None, None), "nothing moves before the link");
    room.until("a part of the list", |room| {
        [room.a.list_out(), room.b.list_in()].iter().all(|flow| flow.is_some_and(|flow| flow.bytes > 0 && flow.bytes < flow.all_bytes))
    });
    let (out, inward) = (room.a.list_out().unwrap(), room.b.list_in().unwrap());
    assert_eq!((out.needed, out.all_bytes), (inward.needed, inward.all_bytes));
    assert!(!room.a.waits_for_the_other_choice());
    room.until("the list", |room| room.b.asking().is_some() && room.a.waits_for_the_other_choice());
    assert_eq!((room.a.list_out(), room.b.list_in(), room.a.speed()), (None, None, None));
    assert_in_order(&logged(&room.a), &["connected", "↑ sending the file list", "↑ the other side has the list"]);
    assert_in_order(&logged(&room.b), &["connected", "↓ reading the file list", "↓ choose the files"]);
}

#[test]
fn a_transfer_without_progress_says_so_once_until_it_moves_again() {
    let (_x, root) = folder("d", &[("a", 100_000)]);
    let mut room = Room::new(true);
    room.a.offer(offer(&root)).unwrap();
    room.until("the transfer", |room| room.b.receiving().is_some_and(|pane| pane.flow.held > 20));
    let stalls = |room: &Room| logged(&room.b).iter().filter(|line| line.contains("nothing new for 10 s")).count();
    let read_only_small_codes = |room: &mut Room| {
        room.now += TICK;
        for side in [&mut room.a, &mut room.b] {
            side.tick(room.now);
        }
        let (from_a, from_b) = (room.a.codes().1, room.b.codes().1);
        room.b.read(&[from_a], false, room.now).unwrap();
        room.a.read(&[from_b], false, room.now).unwrap();
    };
    for _ in 0..300 {
        read_only_small_codes(&mut room);
    }
    assert_eq!(stalls(&room), 1, "{:#?}", logged(&room.b));
    room.settle();
    assert_same(&root, room.b_out.path());
}

#[test]
fn files_that_are_ready_fill_every_place_with_a_code_before_the_link() {
    let out = tempdir().unwrap();
    let mut side = session(1, out.path(), true);
    assert!(!side.has_files_to_send());
    assert_eq!(side.many_codes(6).0.len(), 6, "each place shows the waiting code");
    let (_keep, path) = folder("docs", &[("a.txt", 300)]);
    side.offer(offer(&path)).unwrap();
    assert!(side.has_files_to_send(), "the files wait for the other laptop");
    let (data, _) = side.many_codes(6);
    assert!(data.len() == 6 && data.iter().all(|code| *code == data[0]), "no file data leaves before the link");
    assert_eq!(side.codes().0, Some(data[0].clone()));
}

#[test]
fn nothing_is_sent_before_the_person_has_chosen() {
    let (_x, root) = folder("d", &[("new", 3000), ("same", 3000), ("old", 3000), ("unwanted", 3000)]);
    let mut room = Room::new(false);
    let there = room.b_out.path().join("d");
    fs::create_dir(&there).unwrap();
    fs::copy(root.join("same"), there.join("same")).unwrap();
    fs::write(there.join("old"), "older text").unwrap();
    room.a.offer(offer(&root)).unwrap();
    room.until("the list", |room| room.b.asking().is_some());
    for _ in 0..50 {
        room.step();
    }
    assert_eq!(room.batch_codes, 0);
    let asking = room.b.asking().unwrap();
    let names: Vec<&str> = asking.list.entries.iter().map(|listed| listed.path.as_str()).collect();
    assert_eq!(names, ["d", "d/new", "d/old", "d/same", "d/unwanted"]);
    assert_eq!(asking.standings, [Standing::Same, Standing::New, Standing::Different, Standing::Same, Standing::New]);

    room.b.answer(Picks::from([1]), Picks::new()).unwrap();
    room.settle();
    use FileStatus::*;
    assert_eq!(sent(&room), [Same, Done, Refused, Same, Refused]);
    assert_eq!(received(&room), sent(&room));
    assert_eq!(fs::read_to_string(there.join("old")).unwrap(), "older text", "a file that was not chosen stays");
    assert!(!there.join("unwanted").exists());

    room.a.offer(offer(&root)).unwrap();
    room.until("the second list", |room| room.b.asking().is_some());
    room.b.answer(Picks::from([2, 4]), Picks::from([2])).unwrap();
    room.settle();
    assert_same(&root, room.b_out.path());

    let codes = room.batch_codes;
    room.a.offer(offer(&root)).unwrap();
    room.until("the third list", |room| room.a.sending().unwrap().is_over);
    assert_eq!((sent(&room), room.batch_codes), (vec![Same; 5], codes), "files that are there are not sent and not asked about");
}

#[test]
fn an_existing_file_is_kept_if_new_files_are_accepted_without_asking() {
    let (_x, root) = folder("d", &[("a", 3000)]);
    let mut room = Room::new(true);
    fs::create_dir(room.b_out.path().join("d")).unwrap();
    fs::write(room.b_out.path().join("d/a"), "mine").unwrap();
    room.a.offer(offer(&root)).unwrap();
    room.settle();
    assert_eq!(fs::read_to_string(room.b_out.path().join("d/a")).unwrap(), "mine");
    assert!(room.b.notes().iter().any(|note| note.contains("1 different files are here already")), "{:?}", room.b.notes());
}

#[test]
fn a_restarted_sender_sends_only_what_is_left_and_the_choice_stays() {
    let files = [("a", 200_000), ("b", 200_000), ("c", 200_000), ("no", 100)];
    let (_x, root) = folder("d", &files);
    let mut room = Room::new(false);
    room.a.offer(offer(&root)).unwrap();
    room.until("the list", |room| room.b.asking().is_some());
    room.b.answer(Picks::from([0, 1, 2, 3]), Picks::new()).unwrap();
    room.until("the first file", |room| received(room)[1] == FileStatus::Done);
    let codes = room.batch_codes;
    room.a = session(77, room.a_out.path(), false);
    room.a.offer(offer(&root)).unwrap();
    room.until("the end", |room| room.a.sending().unwrap().is_over);
    use FileStatus::*;
    assert_eq!(sent(&room), [Same, Same, Done, Done, Refused]);
    assert!(room.b.asking().is_none(), "the same list is not asked about twice");
    assert!(room.batch_codes - codes < 2200, "{} codes for two of three files", room.batch_codes - codes);
}

#[test]
fn packets_of_an_open_batch_survive_a_restart_of_the_receiver() {
    let (_x, root) = folder("d", &[("a", 240_000)]);
    let file = root.join("a");
    let mut room = Room::new(true);
    room.a.offer(offer(&file)).unwrap();
    room.until("most packets", |room| room.b.receiving().is_some_and(|pane| pane.flow.held > 800));
    let kept = || fs::read_dir(room.b_out.path()).unwrap().filter(|entry| {
        entry.as_ref().unwrap().file_name().to_string_lossy().starts_with(".qrx-resume-")
    }).count();
    assert_eq!(kept(), 1);
    let codes = room.batch_codes;
    room.b.close();
    room.b = session(77, room.b_out.path(), true);
    room.until("the end", |room| room.b.receiving().is_some_and(|pane| pane.is_over));
    assert_eq!(fs::read(&file).unwrap(), fs::read(room.b_out.path().join("a")).unwrap());
    assert!(room.batch_codes - codes < 350, "{} codes after the restart", room.batch_codes - codes);
    assert_eq!(fs::read_dir(room.b_out.path()).unwrap().count(), 1, "the kept packets are removed");
}

#[test]
fn kept_packets_of_another_transfer_are_removed_at_the_end_and_other_files_are_not() {
    let (_x, root) = folder("d", &[("a", 100_000)]);
    let (_y, small) = folder("e", &[("b", 100)]);
    let mut room = Room::new(true);
    room.a.offer(offer(&root)).unwrap();
    room.until("some packets", |room| room.b.receiving().is_some_and(|pane| pane.flow.held > 20));
    let out = room.b_out.path().to_path_buf();
    fs::write(out.join(".qrx-resume-of-mine"), "a text of the user").unwrap();
    fs::write(out.join(".qrx-resume-of-an-older-build"), [0, 3, 0xD2, 1, 2]).unwrap();
    fs::write(out.join(".qrx-resume-of-qrx-recv"), [0, 3, 0xD1, 1, 2]).unwrap();
    for name in [".qrx-resume-of-mine", ".qrx-resume-of-an-older-build", ".qrx-resume-of-qrx-recv"] {
        fs::set_permissions(out.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    }
    room.a.close();
    room.b.close();
    (room.a, room.b) = (session(8, room.a_out.path(), true), session(9, &out, true));
    room.a.offer(offer(&small)).unwrap();
    room.settle();
    let mut names: Vec<String> = fs::read_dir(&out).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, [".qrx-resume-of-mine", ".qrx-resume-of-qrx-recv", "e"], "kept packets of an older two-way build go too");
}

#[test]
fn a_file_that_changes_after_the_list_is_shown_as_changed() {
    let (_x, root) = folder("d", &[("a", 3000), ("b", 3000)]);
    let mut room = Room::new(true);
    room.a.offer(offer(&root)).unwrap();
    fs::write(root.join("a"), "other text").unwrap();
    room.settle();
    use FileStatus::*;
    assert_eq!((sent(&room), received(&room)), (vec![Done, Changed, Done], vec![Done, Failed, Done]));
    assert_eq!((room.a.state(), room.a.exit_code(), room.b.exit_code()), (State::Error, 1, 1));
    assert_eq!(room.a.notes(), ["d/a changed after the list was made; send it again"]);
}

#[test]
fn a_folder_that_cannot_be_written_is_an_error_and_not_a_long_transfer() {
    let (_x, root) = folder("d", &[("a", 50_000)]);
    let mut room = Room::new(true);
    fs::set_permissions(room.b_out.path(), fs::Permissions::from_mode(0o500)).unwrap();
    if fs::create_dir(room.b_out.path().join("probe")).is_ok() {
        eprintln!("SKIPPED: this user can write everywhere");
        return;
    }
    room.a.offer(offer(&root)).unwrap();
    room.settle();
    fs::set_permissions(room.b_out.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((room.b.state(), room.b.exit_code(), room.batch_codes), (State::Error, 1, 0));
    assert!(room.b.error().unwrap().contains("cannot write to"), "{:?}", room.b.error());
    assert_eq!(sent(&room), [FileStatus::Refused; 2]);
}

#[test]
fn a_pause_and_a_stop_reach_the_other_side() {
    let (_x, root) = folder("d", &[("a", 100_000)]);
    for a_stops in [true, false] {
        let mut room = Room::new(true);
        room.a.offer(offer(&root)).unwrap();
        room.until("some packets", |room| room.b.receiving().is_some_and(|pane| pane.flow.held > 20));
        room.b.toggle_pause();
        for _ in 0..3 {
            room.step();
        }
        assert_eq!((room.a.state(), room.b.state()), (State::Paused, State::Paused));
        room.a.toggle_pause();
        for _ in 0..3 {
            room.step();
        }
        assert_eq!((room.a.state(), room.b.state()), (State::InProgress, State::InProgress));
        if a_stops { room.a.leave() } else { room.b.leave() }
        for _ in 0..4 {
            room.step();
        }
        assert_eq!((room.a.state(), room.b.state()), (State::Stopped, State::Stopped));
        assert!(room.a.may_leave() && room.b.may_leave());
        let codes = (room.a.exit_code(), room.b.exit_code());
        assert_eq!(codes, if a_stops { (130, 2) } else { (2, 130) });
    }
}

#[test]
fn the_look_says_which_direction_works() {
    let mut room = Room::new(true);
    assert_eq!(room.a.look(), Look::Nothing);
    let now = Duration::from_secs(1);
    let (data, system) = room.b.codes();
    room.a.read(std::slice::from_ref(&system), false, now).unwrap();
    assert_eq!(room.a.look(), Look::NotSeen);
    room.now = now;
    for _ in 0..3 {
        room.step();
    }
    assert_eq!((room.a.look(), room.b.look()), (Look::Linked, Look::Linked));

    let later = room.now + SILENCE + TICK;
    room.a.tick(later);
    assert_eq!(room.a.look(), Look::Nothing);
    let mut a = session(5, room.a_out.path(), true);
    a.read(&[data.unwrap()], false, later).unwrap();
    assert_eq!(a.look(), Look::OnlyData);
    let after = later + SILENCE + TICK;
    a.read(&[], true, after).unwrap();
    assert_eq!(a.look(), Look::Unclear);
    let after = after + SILENCE + TICK;
    let (_, own) = a.codes();
    a.read(&[own], false, after).unwrap();
    assert_eq!(a.look(), Look::Mirror);
    let after = after + SILENCE + TICK;
    a.read(&[b"https://example.com".to_vec()], false, after).unwrap();
    assert_eq!(a.look(), Look::Foreign);
}

#[test]
fn only_one_transfer_leaves_this_side_at_a_time() {
    let (_x, root) = folder("d", &[("a", 3000), ("b", 10)]);
    let mut room = Room::new(true);
    room.a.offer(offer(&root)).unwrap();
    assert!(!room.a.can_offer());
    assert!(room.a.offer(offer(&root)).unwrap_err().to_string().contains("not finished"));
    room.settle();
    let new: Picks = standing(&[Standing::New, Standing::Same], Standing::New);
    assert_eq!(new, Picks::from([0]));
    assert!(room.a.can_offer());
}

#[test]
fn a_session_passes_its_facts_to_the_other_side_during_a_transfer() {
    let (_x, root) = folder("d", &[("a", 60_000)]);
    let mut room = Room::new(true);
    let from_a = Facts { shows: Shows::of(15.0, 6, 3, 10, 2), sees: Sees::default() };
    let from_b = Facts { shows: Shows::of(5.0, 1, 1, 10, 0), sees: Sees::of(Some(30.0), Some(4.4), Some(100.0), Some(18.0), Some(3)) };
    room.a.set_facts(from_a);
    room.b.set_facts(from_b);
    assert_eq!((room.a.peer_facts(), room.b.peer_facts()), (None, None));
    room.a.offer(offer(&root)).unwrap();
    room.until("some packets", |room| room.b.receiving().is_some_and(|pane| pane.flow.held > 20));
    assert_eq!((room.a.peer_facts(), room.b.peer_facts()), (Some(from_b), Some(from_a)));
    assert_eq!(room.a.peer_facts().unwrap().sees.module_px(), Some(4.4), "the sender knows the size of its squares in the other camera");
    let read_there = room.b.counts().data;
    assert_eq!(room.a.peer_data_codes_read(), Some(read_there - 1), "the count is one step old: b made its code before it read");
    room.settle();
    assert_same(&root, room.b_out.path());
}
