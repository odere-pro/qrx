use image::{GrayImage, Luma, imageops};
use qrcode::EcLevel;
use qrx::control::State;
use qrx::decode::{QrDecoder, ZxingDecoder};
use qrx::inbox::Inbox;
use qrx::link::{Event, LAST_ROUND, Link, SILENCE, Summary, symbol_size_for};
use qrx::offer::{List, Offer, Picks, Standing, compare, standing};
use qrx::protocol::{self, Code, DATA_OVERHEAD, Facts, Kind, Sees, Shows, classify};
use qrx::render::{QUIET, capacity, encode_qr, to_image};
use qrx::sim::{SimOpts, degrade};
use qrx::verify::verify;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::{TempDir, tempdir};

const TICK: Duration = Duration::from_millis(100);
const LIMIT: u64 = 1 << 26;
const VERSION: u8 = 10;

type Choose = fn(&List, &[Standing]) -> (Picks, Picks);

fn symbol_size(version: u8) -> u16 {
    symbol_size_for(capacity(version, EcLevel::L).unwrap()).unwrap()
}

fn new_files(_: &List, standings: &[Standing]) -> (Picks, Picks) {
    (standing(standings, Standing::New), Picks::new())
}

struct Side {
    link: Link,
    offer: Option<Offer>,
    inbox: Option<Inbox>,
    out: TempDir,
    choose: Choose,
    spoil: Option<fn(&mut Vec<u8>)>,
    sent: Option<Summary>,
    received: Option<Summary>,
    events: Vec<&'static str>,
    shown: Option<Vec<u8>>,
    batch_frames: u64,
}

impl Side {
    fn new(own: u32) -> Side {
        Side {
            link: Link::new(own, symbol_size(VERSION), LIMIT),
            offer: None,
            inbox: None,
            out: tempdir().unwrap(),
            choose: new_files,
            spoil: None,
            sent: None,
            received: None,
            events: Vec::new(),
            shown: None,
            batch_frames: 0,
        }
    }

    fn sending(own: u32, paths: &[PathBuf]) -> Side {
        let mut side = Side::new(own);
        side.send(paths);
        side
    }

    fn send(&mut self, paths: &[PathBuf]) {
        let offer = Offer::build(paths).unwrap();
        self.link.offer(&offer.list).unwrap();
        self.offer = Some(offer);
    }

    fn restart(&mut self, own: u32) {
        let fresh = Side::new(own);
        let old = std::mem::replace(self, fresh);
        self.out = old.out;
        self.choose = old.choose;
        if let Some(offer) = old.offer {
            self.link.offer(&offer.list).unwrap();
            self.offer = Some(offer);
        }
    }

    fn work(&mut self) {
        while let Some(event) = self.link.next_event() {
            match event {
                Event::Linked => self.events.push("linked"),
                Event::Interrupted => {
                    self.inbox.take().map(Inbox::finish);
                    self.events.push("interrupted");
                }
                Event::ListRefused(_) => self.events.push("refused"),
                Event::PeerLeft(_) => self.events.push("left"),
                Event::Offered(list) => {
                    let standings = compare(&list, self.out.path());
                    let (want, replace) = (self.choose)(&list, &standings);
                    self.inbox = Some(Inbox::new(self.out.path(), list, want.clone(), replace, LIMIT));
                    self.link.accept(want, standing(&standings, Standing::Same)).unwrap();
                }
                Event::Pack(picks) => {
                    let mut payload = self.offer.as_ref().unwrap().pack(&picks).unwrap().payload;
                    if let Some(spoil) = self.spoil {
                        spoil(&mut payload);
                    }
                    self.link.packed(&payload).unwrap();
                }
                Event::Save { object, payload } => {
                    let saved = self.inbox.as_mut().unwrap().save(&payload).ok();
                    self.link.saved(object, saved.as_ref().map(|saved| &saved.saved)).unwrap();
                }
                Event::Sent(summary) => self.sent = Some(summary),
                Event::Received(summary) => {
                    assert_eq!(self.inbox.take().unwrap().finish(), Vec::<String>::new());
                    self.received = Some(summary);
                }
            }
        }
    }

    fn codes(&mut self) -> Vec<Vec<u8>> {
        if let Some(code) = self.link.data_code() {
            if let Code::Data(frame) = classify(&code, 0)
                && matches!(frame.object.kind, Kind::Batch { .. })
            {
                self.batch_frames += 1;
            }
            self.shown = Some(code);
        }
        let mut codes = vec![self.link.system_code()];
        codes.extend(self.shown.clone());
        codes
    }

    fn is_done(&self) -> bool {
        !self.link.is_busy()
    }
}

struct Room {
    a: Side,
    b: Side,
    now: Duration,
    loss: f64,
    damage: f64,
    a_is_blind: bool,
    b_is_blind: bool,
    rng: StdRng,
}

impl Room {
    fn new(a: Side, b: Side) -> Room {
        Room {
            a,
            b,
            now: Duration::ZERO,
            loss: 0.0,
            damage: 0.0,
            a_is_blind: false,
            b_is_blind: false,
            rng: StdRng::seed_from_u64(11),
        }
    }

    fn step(&mut self) {
        self.now += TICK;
        self.a.link.tick(self.now);
        self.b.link.tick(self.now);
        let (from_a, from_b) = (self.a.codes(), self.b.codes());
        for (codes, reader, blind) in
            [(from_a, &mut self.b, self.b_is_blind), (from_b, &mut self.a, self.a_is_blind)]
        {
            for mut code in codes {
                if blind || self.rng.random_bool(self.loss) {
                    continue;
                }
                if self.rng.random_bool(self.damage) {
                    let at = self.rng.random_range(0..code.len());
                    code[at] ^= 1 << self.rng.random_range(0..8);
                }
                reader.link.read(&code, self.now).unwrap();
            }
            reader.work();
        }
    }

    fn run(&mut self, steps: usize) {
        for _ in 0..steps {
            self.step();
        }
    }

    fn until(&mut self, what: &str, limit: usize, done: impl Fn(&Room) -> bool) -> usize {
        for step in 0..limit {
            if done(self) {
                return step;
            }
            self.step();
        }
        panic!(
            "{what}: not reached in {limit} steps; a {:?} {:?} {:?}; b {:?} {:?} {:?}",
            self.a.events,
            self.a.link.sending(),
            self.a.link.receiving(),
            self.b.events,
            self.b.link.sending(),
            self.b.link.receiving()
        );
    }

    fn finish(&mut self) -> usize {
        self.until("finished", 60_000, |room| {
            room.a.is_done() && room.b.is_done() && (room.a.sent.is_some() || room.b.sent.is_some())
        })
    }
}

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut data = vec![0; len];
    StdRng::seed_from_u64(seed).fill(&mut data[..]);
    data
}

fn folder(name: &str, files: &[(&str, usize)]) -> (TempDir, PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().join(name);
    fs::create_dir(&root).unwrap();
    for (index, (path, len)) in files.iter().enumerate() {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, noise(*len, index as u64 + name.len() as u64)).unwrap();
    }
    (dir, root)
}

fn assert_same(source: &Path, out: &TempDir) {
    let report = verify(source, &out.path().join(source.file_name().unwrap())).unwrap();
    assert!(report.ok, "{}", report.render());
}

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("samples")
}

#[test]
fn both_sides_send_a_folder_at_the_same_time() {
    let (_x, left) = folder("left", &[("a", 90_000), ("sub/b", 5), ("c", 0)]);
    let right = samples().join("docs");
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&left)), Side::sending(2, std::slice::from_ref(&right)));
    room.until("both busy", 200, |room| room.a.link.receiving().is_some() && room.b.link.receiving().is_some());
    room.finish();
    assert_same(&left, &room.b.out);
    assert_same(&right, &room.a.out);
    assert_eq!(room.a.sent, room.b.received);
    assert_eq!(room.b.sent, room.a.received);
    assert_eq!((room.a.link.state(), room.b.link.state()), (State::Finished, State::Finished));
}

#[test]
fn heavy_loss_and_damage_only_cost_time() {
    let (_x, root) = folder("d", &[("a", 60_000), ("b", 20_000)]);
    for (loss, damage) in [(0.3, 0.1), (0.8, 0.0), (0.5, 0.5)] {
        let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
        (room.loss, room.damage) = (loss, damage);
        room.finish();
        assert_same(&root, &room.b.out);
        assert!(damage == 0.0 || room.b.link.counts().damaged > 0);
    }
}

#[test]
fn a_clean_channel_needs_few_frames_beyond_the_files() {
    let (_x, root) = folder("d", &[("a", 200_000)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    room.finish();
    let needed = 200_000 / symbol_size(VERSION) as u64;
    assert_eq!(needed, 803, "249 bytes of file data in each code of version 10");
    assert!(room.a.batch_frames < needed + needed / 10, "{} frames for {needed}", room.a.batch_frames);
}

#[test]
fn a_second_run_sends_nothing_that_is_already_there() {
    let (_x, root) = folder("d", &[("a", 50_000), ("b", 10)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    room.finish();
    room.a.sent = None;
    room.a.batch_frames = 0;
    room.a.send(std::slice::from_ref(&root));
    room.finish();
    let sent = room.a.sent.clone().unwrap();
    assert_eq!((sent.saved.len(), sent.same.len(), room.a.batch_frames), (0, 3, 0));
}

#[test]
fn only_the_chosen_files_arrive_and_the_sender_is_told() {
    let (_x, root) = folder("d", &[("changed", 9), ("skip", 9), ("take", 9)]);
    let mut b = Side::new(2);
    fs::create_dir(b.out.path().join("d")).unwrap();
    fs::write(b.out.path().join("d/changed"), "mine").unwrap();
    b.choose = |list, standings| {
        assert_eq!(standings, [Standing::Same, Standing::Different, Standing::New, Standing::New]);
        let take = list.entries.iter().position(|listed| listed.path == "d/take").unwrap();
        (Picks::from([take as u32]), Picks::new())
    };
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), b);
    room.finish();
    assert_eq!(fs::read(room.b.out.path().join("d/changed")).unwrap(), b"mine");
    assert!(!room.b.out.path().join("d/skip").exists() && room.b.out.path().join("d/take").exists());
    let sent = room.a.sent.unwrap();
    assert_eq!((sent.saved, sent.same, sent.refused), (Picks::from([3]), Picks::from([0]), Picks::from([1, 2])));
}

#[test]
fn a_file_that_changes_during_the_transfer_fails_and_the_others_arrive() {
    let (_x, root) = folder("d", &[("big", 300_000), ("small", 40)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    fs::write(root.join("small"), "changed after the list").unwrap();
    room.finish();
    let sent = room.a.sent.unwrap();
    assert_eq!((sent.saved, sent.failed), (Picks::from([0, 1]), Picks::from([2])));
    assert!(room.b.out.path().join("d/big").exists() && !room.b.out.path().join("d/small").exists());
}

#[test]
fn damaged_batches_are_asked_for_again_and_then_given_up() {
    let (_x, root) = folder("d", &[("a", 5000)]);
    let mut a = Side::sending(1, std::slice::from_ref(&root));
    a.spoil = Some(|payload| *payload.last_mut().unwrap() ^= 1);
    let mut room = Room::new(a, Side::new(2));
    room.until("the first refusal", 500, |room| {
        room.b.link.receiving().is_some_and(|flow| flow.all_files == 2) && room.a.batch_frames > 40
    });
    room.a.spoil = None;
    room.finish();
    assert_same(&root, &room.b.out);

    let mut a = Side::sending(3, std::slice::from_ref(&root));
    a.spoil = Some(|payload| *payload.last_mut().unwrap() ^= 1);
    let mut room = Room::new(a, Side::new(4));
    room.finish();
    assert_eq!(room.a.sent.unwrap().failed, Picks::from([0, 1]));
    assert!(fs::read_dir(room.b.out.path()).unwrap().next().is_none(), "nothing damaged may be written");
    assert!(room.a.batch_frames < 60 * LAST_ROUND as u64);
}

#[test]
fn either_side_can_pause_and_either_side_can_continue() {
    let (_x, root) = folder("d", &[("a", 100_000)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    room.until("some packets", 500, |room| room.b.link.receiving().is_some_and(|flow| flow.held > 20));
    for b_pauses in [true, false] {
        if b_pauses { room.b.link.toggle_pause() } else { room.a.link.toggle_pause() }
        room.run(3);
        assert_eq!((room.a.link.state(), room.b.link.state()), (State::Paused, State::Paused));
        let before = room.a.batch_frames;
        room.run(50);
        assert_eq!(room.a.batch_frames, before, "nothing new is shown during a pause");
        if b_pauses { room.a.link.toggle_pause() } else { room.b.link.toggle_pause() }
        room.run(3);
        assert_eq!((room.a.link.state(), room.b.link.state()), (State::InProgress, State::InProgress));
    }
    room.finish();
    assert_same(&root, &room.b.out);
}

#[test]
fn a_stop_on_either_side_stops_both() {
    let (_x, root) = folder("d", &[("a", 100_000)]);
    for a_stops in [true, false] {
        let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
        room.until("some packets", 500, |room| room.b.link.receiving().is_some_and(|flow| flow.held > 20));
        if a_stops { room.a.link.leave() } else { room.b.link.leave() }
        assert!(!room.a.link.may_leave() && !room.b.link.may_leave());
        room.run(4);
        assert_eq!((room.a.link.state(), room.b.link.state()), (State::Stopped, State::Stopped));
        assert!(room.a.link.may_leave() && room.b.link.may_leave());
        assert!(fs::read_dir(room.b.out.path()).unwrap().next().is_none());
    }
}

#[test]
fn nothing_is_sent_while_one_side_cannot_see() {
    let (_x, root) = folder("d", &[("a", 50_000)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    room.b_is_blind = true;
    room.run(50);
    assert!(room.a.link.sight().reads_system && !room.a.link.sight().is_seen);
    assert!(!room.b.link.sight().reads_system);
    room.b_is_blind = false;
    room.until("some packets", 500, |room| room.b.link.receiving().is_some_and(|flow| flow.held > 20));

    room.b_is_blind = true;
    room.run(SILENCE.as_millis() as usize / TICK.as_millis() as usize + 3);
    assert!(!room.a.link.sight().is_seen, "the sender learns that it is not seen any more");
    let held = room.a.batch_frames;
    room.run(50);
    assert_eq!(room.a.batch_frames, held);
    room.b_is_blind = false;
    room.finish();
    assert_same(&root, &room.b.out);
    assert_eq!(room.b.events, ["linked"], "a covered camera does not start the transfer again");
}

#[test]
fn a_restart_of_either_side_continues_with_what_is_left() {
    let files: Vec<(String, usize)> = (0..8).map(|index| (format!("f{index}"), 100_000)).collect();
    let files: Vec<(&str, usize)> = files.iter().map(|(name, len)| (name.as_str(), *len)).collect();
    let (_x, root) = folder("d", &files);
    for a_restarts in [true, false] {
        let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
        room.until("half", 5000, |room| room.b.link.receiving().is_some_and(|flow| flow.files >= 4));
        if a_restarts { room.a.restart(77) } else { room.b.restart(77) }
        room.finish();
        assert_same(&root, &room.b.out);
        let received = room.b.received.unwrap();
        assert!(received.same.len() >= 4 && received.failed.is_empty(), "{received:?}");
    }
}

#[test]
fn packets_of_an_open_batch_are_kept_if_the_sender_restarts() {
    let (_x, root) = folder("d", &[("a", 240_000)]);
    let file = root.join("a");
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&file)), Side::new(2));
    room.until("most packets", 3000, |room| room.b.link.receiving().is_some_and(|flow| flow.held > 800));
    room.a.restart(77);
    room.finish();
    assert_eq!(fs::read(&file).unwrap(), fs::read(room.b.out.path().join("a")).unwrap());
    assert!(room.a.batch_frames < 300, "{} frames after the restart", room.a.batch_frames);
}

#[test]
fn a_third_screen_and_a_mirror_are_ignored() {
    let (_x, root) = folder("d", &[("a", 20_000)]);
    let (_y, other) = folder("evil", &[("x", 20_000)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    room.run(3);
    let mut third = Side::sending(3, std::slice::from_ref(&other));
    let mut lured = protocol::System {
        from: 2,
        to: 3,
        state: State::NotStarted,
        paused: false,
        leaving: false,
        saw_leaving: false,
        pause_turn: 0,
        data_codes_read: 0,
        report: None,
        facts: Facts::default(),
    };
    let mut pushed = 0;
    for turn in 0..200 {
        lured.data_codes_read = turn;
        third.link.read(&lured.encode(), room.now).unwrap();
        let intruding = third.codes();
        pushed += matches!(classify(&intruding[1], 0), Code::Data(frame) if frame.object.kind == Kind::List) as u32;
        for code in intruding.into_iter().chain(room.b.codes()) {
            room.b.link.read(&code, room.now).unwrap();
        }
        room.step();
    }
    room.finish();
    assert_eq!(pushed, 200, "the third screen must offer its files");
    assert_same(&root, &room.b.out);
    assert_eq!(room.b.events, ["linked"]);
    assert!(!room.b.out.path().join("evil").exists());
    let counts = room.b.link.counts();
    assert!(counts.own > 0 && counts.other_session > 0, "{counts:?}");
}

#[test]
fn a_hostile_list_is_refused_on_both_sides() {
    let mut a = Side::new(1);
    a.link = Link::new(1, 240, u64::MAX);
    let entry = qrx::verify::Entry::File { size: LIMIT + 1, sha256: "0".repeat(64), mode: 0o644 };
    let list = List { number: 1, entries: vec![qrx::offer::Listed { path: "huge".into(), entry }] };
    a.link.offer(&list).unwrap();
    let mut room = Room::new(a, Side::new(2));
    room.run(30);
    assert_eq!((room.a.events, room.b.events), (vec!["linked", "refused"], vec!["linked", "refused"]));
    assert!(!room.a.link.is_busy() && !room.b.link.is_busy());
}

fn picture(codes: &[(&[u8], u8, EcLevel, i64, i64)], width: u32, height: u32) -> GrayImage {
    let mut screen = GrayImage::from_pixel(width, height, Luma([20]));
    for (bytes, version, ec, x, y) in codes {
        let image = to_image(&encode_qr(bytes, *version, *ec).unwrap(), 6, QUIET);
        imageops::overlay(&mut screen, &image, *x, *y);
    }
    screen
}

#[test]
fn codes_in_one_picture_are_sorted_by_content_wherever_they_are() {
    let (_x, root) = folder("d", &[("a", 50_000)]);
    let mut room = Room::new(Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
    room.until("some packets", 500, |room| room.b.link.receiving().is_some_and(|flow| flow.held > 5));
    let codes = room.a.codes();
    let (system, data) = (codes[0].as_slice(), codes[1].as_slice());
    let foreign = b"https://example.com/ticket".as_slice();
    let (l, m) = (EcLevel::L, EcLevel::M);
    let layouts = [
        ("side by side", vec![(data, 10, l, 20, 20), (system, 5, m, 420, 20)], (1, 1, 0)),
        ("swapped", vec![(system, 5, m, 20, 20), (data, 10, l, 320, 20)], (1, 1, 0)),
        ("stacked", vec![(system, 5, m, 20, 20), (data, 10, l, 20, 320)], (1, 1, 0)),
        ("data only", vec![(data, 10, l, 20, 20)], (1, 0, 0)),
        ("system only", vec![(system, 5, m, 20, 20)], (0, 1, 0)),
        ("with a foreign code", vec![(foreign, 5, m, 20, 420), (data, 10, l, 20, 20), (system, 5, m, 420, 20)], (1, 1, 1)),
    ];
    let mut rng = StdRng::seed_from_u64(5);
    for (name, layout, expected) in layouts {
        let seen = degrade(&picture(&layout, 740, 740), &SimOpts::profile("camera").unwrap(), &mut rng);
        let mut found = (0, 0, 0);
        for code in ZxingDecoder.decode(&seen) {
            match classify(&code, 2) {
                Code::Data(_) => found.0 += 1,
                Code::System(_) => found.1 += 1,
                Code::Foreign => found.2 += 1,
                other => panic!("{name}: {other:?}"),
            }
        }
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn every_sample_arrives_unchanged() {
    let mut inputs: Vec<PathBuf> = fs::read_dir(samples()).unwrap().map(|entry| entry.unwrap().path()).collect();
    inputs.sort();
    let mut room = Room::new(Side::sending(1, &inputs), Side::new(2));
    room.loss = 0.2;
    room.finish();
    for input in &inputs {
        assert_same(input, &room.b.out);
    }
    assert!(room.a.sent.unwrap().failed.is_empty());
}

#[test]
fn a_data_code_fills_its_qr_code_and_all_but_22_bytes_are_file_data() {
    let (_x, root) = folder("d", &[("a", 30_000)]);
    for (version, file_data) in [(11, 299), (15, 498), (18, 696)] {
        let room_in_code = capacity(version, EcLevel::L).unwrap();
        assert_eq!((symbol_size(version), room_in_code - DATA_OVERHEAD), (file_data, file_data as usize));
        let (mut a, mut b) = (Side::sending(1, std::slice::from_ref(&root)), Side::new(2));
        (a.link, b.link) = (Link::new(1, file_data, LIMIT), Link::new(2, file_data, LIMIT));
        a.send(std::slice::from_ref(&root));
        let mut room = Room::new(a, b);
        let idle = room.a.link.data_code().unwrap();
        assert_eq!(idle.len(), room_in_code, "a waiting code of version {version}");
        room.until("a batch", 500, |room| room.b.link.receiving().is_some_and(|flow| flow.held > 5));
        let code = room.a.link.data_code().unwrap();
        let Code::Data(frame) = classify(&code, 2) else { panic!("not a data code") };
        assert_eq!((code.len(), frame.packet.len() - 4, frame.object.kind), (room_in_code, file_data as usize, Kind::Batch { round: 1, last: true }));
        assert!(encode_qr(&code, version, EcLevel::L).is_ok() && encode_qr(&code, version - 1, EcLevel::L).is_err());
        room.finish();
        assert_same(&root, &room.b.out);
        assert!(room.a.batch_frames < 30_000 / file_data as u64 + 15, "{} codes for version {version}", room.a.batch_frames);
    }
}

#[test]
fn each_side_learns_what_the_other_side_shows_and_what_its_camera_sees() {
    let from_a = Facts { shows: Shows::of(15.0, 6, 1, 11, 4), sees: Sees::of(Some(30.0), Some(4.6), Some(90.0), Some(1.0), Some(3)) };
    let from_b = Facts { shows: Shows::of(5.0, 1, 1, 11, 0), sees: Sees::of(Some(29.0), Some(5.2), Some(70.0), Some(5.5), Some(3)) };
    let mut room = Room::new(Side::new(1), Side::new(2));
    room.a.link.set_facts(from_a);
    room.b.link.set_facts(from_b);
    assert_eq!((room.a.link.peer_facts(), room.a.link.peer_data_codes_read()), (None, None));
    room.b_is_blind = true;
    room.run(3);
    let unseen = Facts { shows: from_b.shows, sees: Sees::default() };
    assert_eq!(room.a.link.peer_facts(), Some(unseen), "a side that does not read this side tells nothing about its screen");
    assert_eq!((room.b.link.peer_facts(), room.a.link.peer_data_codes_read()), (None, None));
    room.b_is_blind = false;
    room.run(3);
    assert_eq!((room.a.link.peer_facts(), room.b.link.peer_facts()), (Some(from_b), Some(from_a)));
    assert!(room.a.link.peer_data_codes_read() > Some(0));
    let later = Facts { sees: Sees::default(), ..from_b };
    room.b.link.set_facts(later);
    room.run(1);
    assert_eq!(room.a.link.peer_facts(), Some(later), "the newest message counts");
    room.b_is_blind = true;
    room.a_is_blind = true;
    room.run(SILENCE.as_millis() as usize / TICK.as_millis() as usize + 1);
    assert_eq!((room.a.link.peer_facts(), room.b.link.peer_facts()), (None, None), "old facts are not kept after the link is lost");
}
