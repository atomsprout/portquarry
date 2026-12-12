//! The movie player of mediaserverd, `com.apple.fig.movie`, for movies in an app's bundle.
//!
//! On iOS 6 an app's AVPlayer (and so MPMoviePlayerController) is a FigPlayerRemote: the
//! player and its items live in mediaserverd and MediaToolbox's client calls them through the
//! `figmovie` MIG subsystem (2020-2081), and hears of their notifications through the
//! `figmoviecallbacks` one (3030-3031). Without mediaserverd the look-up fails with 1102, the
//! AVPlayer reports "server connection died" and an intro movie never ends.
//!
//! This server plays the movie without picture or sound: items are ready, shortly after they
//! become current, with the length and picture size read from the file, the play head runs with
//! the wall clock at the rate the app sets, and at the end the item says it played to the end
//! and the player stops, as a real one does, so the app moves on.
//!
//! Showing the picture would take decoding the movie on the host (SPY mouse's is MPEG-4 Part 2,
//! not H.264) and drawing it where the app's AVPlayerLayer is: a real server hands the client
//! video slots (`VideoSlotArray`) of the render server, which the runtime doesn't have. Sound
//! would go through the host's audio like the app's own. The timebase callback (3031) is never
//! sent, requests not handled here (such as 2044) are refused, and the other mediaserverd
//! services (`com.apple.coremedia.*`) are still missing.
//!
//! Set `PQ_MEDIA_TRACE` to log the requests and notifications.

use super::{Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use crate::movie::{read_movie_info, MovieInfo};
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::collections::{HashMap, VecDeque};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const SERVICE: &[u8] = b"com.apple.fig.movie";

macro_rules! media_trace {
    ($($argument:tt)*) => {{
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        eprintln!("[media {:02}.{:03}]{}", now.as_secs() % 60, now.subsec_millis(), format!($($argument)*));
    }};
}

const CREATE_PLAYER: u32 = 0x7e4;
const INVALIDATE_PLAYER: u32 = 0x7e5;
const CREATE_ITEM: u32 = 0x7e6;
const INVALIDATE_ITEM: u32 = 0x7e7;
const COPY_PLAYER_PROPERTY: u32 = 0x7e8;
const SET_PLAYER_PROPERTY: u32 = 0x7e9;
const COPY_PLAYER_PROPERTY_OUT_OF_LINE: u32 = 0x7ea;
const SET_PLAYER_PROPERTY_OUT_OF_LINE: u32 = 0x7eb;
const COPY_ITEM_PROPERTY: u32 = 0x7ec;
const SET_ITEM_PROPERTY: u32 = 0x7ed;
const COPY_ITEM_PROPERTY_OUT_OF_LINE: u32 = 0x7ee;
const SET_ITEM_PROPERTY_OUT_OF_LINE: u32 = 0x7ef;
const ADD_TO_PLAY_QUEUE: u32 = 0x7f0;
const REMOVE_FROM_PLAY_QUEUE: u32 = 0x7f1;
const COPY_PLAY_QUEUE_ITEM: u32 = 0x7f2;
const COPY_TRACK_PROPERTY: u32 = 0x7f7;
const MORE_NOTIFICATIONS: u32 = 0x7fe;
const PLAYER_NOTIFICATION: u32 = 0x7ff;
const ITEM_NOTIFICATION: u32 = 0x801;
/// figmoviecallbacks: notifications are waiting; the client fetches them.
const NOTIFICATIONS_PENDING: u32 = 0xbd6;

/// The kinds of notification the pending message names, which pick the fetch request.
const PLAYER_KIND: u32 = 1;
const ITEM_KIND: u32 = 4;

/// kCMBaseObjectError_ValueNotAvailable: a property the server knows but has no value for.
const VALUE_NOT_AVAILABLE: i32 = -12783;
/// MIG_BAD_ID: a request the server doesn't handle.
const BAD_ID: i32 = -303;
/// The process id the client keeps for the server; it is only used to name it.
const SERVER_PID: u32 = 76;

pub(crate) type Resolver = Box<dyn Fn(&Path) -> Option<PathBuf>>;

enum Note {
    Player(&'static str),
    Item(u64, &'static str),
}

struct Player {
    id: u64,
    /// The client's FigPlayer, which the pending message names.
    client: u32,
    /// The client's receive port for figmoviecallbacks messages.
    callbacks: u32,
    queue: Vec<u64>,
    rate: f32,
    action_at_end: Option<String>,
}

struct Item {
    /// The client's FigPlaybackItem, which item notifications name.
    client: u32,
    info: Option<MovieInfo>,
    /// The play head, in seconds, when the rate last changed.
    position: f64,
    /// When the play head last started moving, while it moves.
    since: Option<Instant>,
    ended: bool,
    /// When the item says it has buffered enough to play on, once it became current.
    buffered_at: Option<Instant>,
}

impl Item {
    fn length(&self) -> f64 {
        self.info.map_or(0.0, |info| info.seconds())
    }

    fn time(&self, rate: f32, now: Instant) -> f64 {
        let moved = self.since.map_or(0.0, |since| now.duration_since(since).as_secs_f64() * f64::from(rate));
        (self.position + moved).clamp(0.0, self.length())
    }
}

pub(super) struct MediaServer {
    service: u32,
    resolve: Resolver,
    /// Each player's own port.
    players: HashMap<u32, Player>,
    /// The other ports the server hands a client; requests to them are refused.
    other_ports: Vec<u32>,
    items: HashMap<u64, Item>,
    /// Notifications for the client to fetch, with the port of the player each concerns. The
    /// client fetches them through the server port it was given, for all its players at once.
    notes: VecDeque<(u32, Note)>,
    /// A pending message went out and the client hasn't fetched everything it named since.
    signalled: bool,
    next_object: u64,
    trace: bool,
}

impl MediaServer {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.players.contains_key(&port) || self.other_ports.contains(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) {
        let gone: Vec<_> = self
            .players
            .iter()
            .filter(|(_, player)| player.callbacks == port)
            .map(|(&own, _)| own)
            .collect();
        for own in gone {
            self.remove_player(own);
        }
    }

    fn remove_player(&mut self, port: u32) {
        if let Some(player) = self.players.remove(&port) {
            for item in player.queue {
                self.items.remove(&item);
            }
            self.notes.retain(|(player, _)| *player != port);
        }
    }

    fn player_of(&self, item: u64) -> Option<u32> {
        self.players.iter().find(|(_, player)| player.queue.first() == Some(&item)).map(|(&port, _)| port)
    }

    fn deadline(&self) -> Option<Instant> {
        let buffered = self.items.values().filter_map(|item| item.buffered_at).min();
        self.players
            .values()
            .filter(|player| player.rate > 0.0)
            .filter_map(|player| {
                let item = self.items.get(player.queue.first()?)?;
                let since = item.since.filter(|_| !item.ended)?;
                let left = (item.length() - item.position).max(0.0) / f64::from(player.rate);
                since.checked_add(Duration::from_secs_f64(left))
            })
            .min()
            .into_iter()
            .chain(buffered)
            .min()
    }
}

impl Mach {
    pub(crate) fn install_media_server(&mut self, resolve: Resolver, trace: bool) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.media_server = Some(MediaServer {
            service,
            resolve,
            players: HashMap::new(),
            other_ports: Vec::new(),
            items: HashMap::new(),
            notes: VecDeque::new(),
            signalled: false,
            next_object: 1,
            trace,
        });
        Some(())
    }

    pub(crate) fn media_deadline(&self) -> Option<Instant> {
        self.media_server.as_ref()?.deadline()
    }

    /// Says which items have buffered, and ends the movies whose play head reached the end.
    pub(crate) fn refresh_media(&mut self) {
        let Some(server) = self.media_server.as_mut() else { return };
        let now = Instant::now();
        let buffered: Vec<u64> = server
            .items
            .iter_mut()
            .filter(|(_, item)| item.buffered_at.is_some_and(|at| at <= now))
            .map(|(&id, item)| {
                item.buffered_at = None;
                id
            })
            .collect();
        for id in buffered {
            let server = self.media_server.as_mut().unwrap();
            if let Some(port) = server.player_of(id) {
                self.post_media_notes(port, [
                    Note::Item(id, "ReadyForPlayback"),
                    Note::Item(id, "StreamLikelyToKeepUp"),
                    Note::Item(id, "StreamBufferFull"),
                ]);
            }
        }
        let server = self.media_server.as_mut().unwrap();
        let mut ended = Vec::new();
        for (&port, player) in &server.players {
            let Some(&id) = player.queue.first() else { continue };
            let Some(item) = server.items.get(&id) else { continue };
            if player.rate > 0.0 && !item.ended && item.since.is_some() && item.time(player.rate, now) >= item.length() {
                ended.push((port, id));
            }
        }
        for (port, id) in ended {
            let server = self.media_server.as_mut().unwrap();
            let item = server.items.get_mut(&id).unwrap();
            item.position = item.length();
            item.since = None;
            item.ended = true;
            let player = server.players.get_mut(&port).unwrap();
            player.rate = 0.0;
            if server.trace {
                media_trace!(" item {id} played to the end");
            }
            self.post_media_notes(port, [Note::Item(id, "DidPlayToTheEnd"), Note::Player("RateDidChange")]);
        }
    }

    fn post_media_notes(&mut self, port: u32, notes: impl IntoIterator<Item = Note>) {
        let Some(server) = self.media_server.as_mut() else { return };
        server.notes.extend(notes.into_iter().map(|note| (port, note)));
        self.signal_media_notes();
    }

    /// Tells the client of the player the first notification concerns that it is waiting.
    fn signal_media_notes(&mut self) {
        let Some(server) = self.media_server.as_mut() else { return };
        if server.signalled {
            return;
        }
        let Some((port, note)) = server.notes.front() else { return };
        let kind = note_kind(Some(note));
        let Some(player) = server.players.get(port) else { return };
        let (callbacks, client) = (player.callbacks, player.client);
        if !self.replies.contains_key(&callbacks) {
            return;
        }
        server.signalled = true;
        let mut message: Vec<u8> = [17u32 << 8, 0x2c, 0, callbacks, 0, NOTIFICATIONS_PENDING]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        message.extend(NDR);
        message.extend(u64::from(client).to_le_bytes());
        message.extend(kind.to_le_bytes());
        self.enqueue(callbacks, message);
    }

    pub(super) fn media_server_message(
        &mut self,
        destination: u32,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, reply, id) = (word(request, 0), word(request, 12), word(request, 20));
        let server = self.media_server.as_ref().ok_or(SEND_INVALID_DEST)?;
        let trace = server.trace;
        if trace {
            media_trace!(" request {id:#x} to {destination:#x} bits {bits:#x} size {}", request.len());
        }
        if reply == 0 {
            return Ok(());
        }
        let queue = self.replies.get(&reply).ok_or(SEND_INVALID_DATA)?;
        if queue.messages.len() >= queue.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        let body = &request[HEADER_SIZE..];
        if destination == server.service {
            if id != CREATE_PLAYER || bits & 0x8000_0000 == 0 || body.len() < 0x40 || word(body, 0) != 3 {
                return Err(SEND_INVALID_DATA);
            }
            return self.create_media_player(reply, body);
        }
        if matches!(id, PLAYER_NOTIFICATION | ITEM_NOTIFICATION | MORE_NOTIFICATIONS) {
            self.fetch_media_note(reply, id);
            return Ok(());
        }
        if !server.players.contains_key(&destination) {
            if trace {
                media_trace!("   unhandled {:02x?}", &body[..body.len().min(96)]);
            }
            self.media_status(reply, id, BAD_ID);
            return Ok(());
        }
        let simple = |at: usize| body.get(at..).filter(|_| bits & 0x8000_0000 == 0);
        match id {
            INVALIDATE_PLAYER => {
                self.media_server.as_mut().unwrap().remove_player(destination);
                self.media_status(reply, id, 0);
            }
            CREATE_ITEM => {
                if body.len() < 0x28 || word(body, 0) != 1 || body[15] != 1 {
                    return Err(SEND_INVALID_DATA);
                }
                let (address, size) = (word(body, 4), word(body, 8));
                let mut url = vec![0; size.min(4096) as usize];
                if !memory.read_raw(address, &mut url) {
                    return Err(SEND_INVALID_DATA);
                }
                let client = word(body, 0x1c);
                self.create_media_item(reply, &url, client);
            }
            INVALIDATE_ITEM => {
                let item = simple(8).filter(|rest| rest.len() >= 8).map(|rest| u64_at(rest, 0));
                let server = self.media_server.as_mut().unwrap();
                if let Some(item) = item {
                    if server.player_of(item).is_none() {
                        server.items.remove(&item);
                    }
                }
                self.media_status(reply, id, 0);
            }
            COPY_PLAYER_PROPERTY | COPY_PLAYER_PROPERTY_OUT_OF_LINE => {
                let key = simple(8).and_then(|rest| mig_string(rest, 0)).ok_or(SEND_INVALID_DATA)?;
                let value = self.media_player_property(destination, &key);
                self.media_property_reply(reply, id, &key, value, id == COPY_PLAYER_PROPERTY_OUT_OF_LINE, memory, vm)?;
            }
            COPY_ITEM_PROPERTY | COPY_ITEM_PROPERTY_OUT_OF_LINE => {
                let rest = simple(8).filter(|rest| rest.len() >= 8).ok_or(SEND_INVALID_DATA)?;
                let item = u64_at(rest, 0);
                let key = mig_string(rest, 8).ok_or(SEND_INVALID_DATA)?;
                let value = self.media_item_property(item, &key);
                self.media_property_reply(reply, id, &key, value, id == COPY_ITEM_PROPERTY_OUT_OF_LINE, memory, vm)?;
            }
            SET_PLAYER_PROPERTY => {
                let rest = simple(8).ok_or(SEND_INVALID_DATA)?;
                let key = mig_string(rest, 0).ok_or(SEND_INVALID_DATA)?;
                let value = inline_value(rest, 8 + padded(word(rest, 4) as usize));
                if trace {
                    media_trace!("   set player {key} = {value:?}");
                }
                self.set_media_player_property(destination, &key, value);
                self.media_status(reply, id, 0);
            }
            SET_ITEM_PROPERTY => {
                let rest = simple(8).filter(|rest| rest.len() >= 8).ok_or(SEND_INVALID_DATA)?;
                let key = mig_string(rest, 8).ok_or(SEND_INVALID_DATA)?;
                if trace {
                    let value = inline_value(rest, 16 + padded(word(rest, 12) as usize));
                    media_trace!("   set item {} {key} = {value:?}", u64_at(rest, 0));
                }
                self.media_status(reply, id, 0);
            }
            SET_PLAYER_PROPERTY_OUT_OF_LINE | SET_ITEM_PROPERTY_OUT_OF_LINE => {
                if trace {
                    media_trace!("   set out of line {:02x?}", &body[..body.len().min(96)]);
                }
                self.media_status(reply, id, 0);
            }
            ADD_TO_PLAY_QUEUE => {
                let rest = simple(8).filter(|rest| rest.len() >= 16).ok_or(SEND_INVALID_DATA)?;
                let status = self.add_media_item(destination, u64_at(rest, 0), u64_at(rest, 8));
                self.media_status(reply, id, status);
            }
            COPY_PLAY_QUEUE_ITEM => {
                let rest = simple(8).filter(|rest| rest.len() >= 8).ok_or(SEND_INVALID_DATA)?;
                let after = u64_at(rest, 0);
                let server = self.media_server.as_ref().unwrap();
                let queue = &server.players[&destination].queue;
                let next = if after == 0 {
                    queue.first()
                } else {
                    queue.iter().skip_while(|&&item| item != after).nth(1)
                };
                // The client takes the answer for its own FigPlaybackItem, not the server's id;
                // one it doesn't know reads as no current item.
                let client = next.and_then(|next| server.items.get(next)).map_or(0, |item| u64::from(item.client));
                let mut packet = media_header(0x1200, reply, id);
                packet.extend(NDR);
                packet.extend(0u32.to_le_bytes());
                packet.extend(client.to_le_bytes());
                self.send_media_reply(reply, packet);
            }
            COPY_TRACK_PROPERTY => {
                let rest = simple(8).filter(|rest| rest.len() >= 12).ok_or(SEND_INVALID_DATA)?;
                let (item, track) = (u64_at(rest, 0), word(rest, 8));
                let key = mig_string(rest, 12).ok_or(SEND_INVALID_DATA)?;
                let value = self.media_track_property(item, track, &key);
                self.media_property_reply(reply, id, &key, value, true, memory, vm)?;
            }
            REMOVE_FROM_PLAY_QUEUE => {
                let rest = simple(8).filter(|rest| rest.len() >= 8).ok_or(SEND_INVALID_DATA)?;
                self.remove_media_item(destination, u64_at(rest, 0));
                self.media_status(reply, id, 0);
            }
            _ => {
                if trace {
                    media_trace!("   unhandled {:02x?}", &body[..body.len().min(96)]);
                }
                self.media_status(reply, id, BAD_ID);
            }
        }
        Ok(())
    }

    fn create_media_player(&mut self, reply: u32, body: &[u8]) -> Result<(), u32> {
        let callbacks = word(body, 4);
        let client = word(body, 0x30);
        let mut ports = [0; 3];
        for port in &mut ports {
            *port = self.allocate_name().ok_or(SEND_TIMED_OUT)?;
            self.issue_send(*port);
        }
        let server = self.media_server.as_mut().unwrap();
        let id = server.next_object;
        server.next_object += 1;
        server.other_ports.extend(&ports[1..]);
        server.players.insert(
            ports[0],
            Player { id, client, callbacks, queue: Vec::new(), rate: 0.0, action_at_end: None },
        );
        if server.trace {
            media_trace!(" player {id} on {:#x} for {client:#x}, callbacks {callbacks:#x}", ports[0]);
        }
        let mut packet = media_header(0x8000_1200, reply, CREATE_PLAYER);
        packet.extend(3u32.to_le_bytes());
        for port in ports {
            packet.extend(port.to_le_bytes());
            packet.extend([0, 0, 0, 0, 0, 0, 17, 0]);
        }
        packet.extend(NDR);
        packet.extend(SERVER_PID.to_le_bytes());
        packet.extend(id.to_le_bytes());
        self.send_media_reply(reply, packet);
        Ok(())
    }

    fn create_media_item(&mut self, reply: u32, url: &[u8], client: u32) {
        let server = self.media_server.as_mut().unwrap();
        let url = url.split(|&byte| byte == 0).next().unwrap_or_default();
        let path = guest_path(url).and_then(|path| (server.resolve)(Path::new(std::ffi::OsStr::from_bytes(&path))));
        let info = path.as_deref().and_then(|path| read_movie_info(path).ok());
        let id = server.next_object;
        server.next_object += 1;
        if server.trace {
            media_trace!(" item {id} for {client:#x}: {} -> {path:?} {info:?}", String::from_utf8_lossy(url));
        }
        server.items.insert(id, Item { client, info, position: 0.0, since: None, ended: false, buffered_at: None });
        let mut packet = media_header(0x1200, reply, CREATE_ITEM);
        packet.extend(NDR);
        packet.extend(0u32.to_le_bytes());
        packet.extend(id.to_le_bytes());
        self.send_media_reply(reply, packet);
    }

    fn add_media_item(&mut self, port: u32, item: u64, after: u64) -> i32 {
        let server = self.media_server.as_mut().unwrap();
        if !server.items.contains_key(&item) {
            return VALUE_NOT_AVAILABLE;
        }
        let player = server.players.get_mut(&port).unwrap();
        let at = player.queue.iter().position(|&queued| queued == after).map_or(player.queue.len(), |at| at + 1);
        player.queue.insert(at, item);
        if at != 0 {
            return 0;
        }
        let rate = player.rate;
        let ready = server.items[&item].info.is_some();
        if let Some(current) = server.items.get_mut(&item) {
            current.since = (rate > 0.0).then(Instant::now);
            // MediaPlayer resets its buffering state when AVPlayer reports the new current item,
            // which it does a moment after the notification, and starts playing as soon as the
            // item is ready; a ready item that went first would be paused by that reset.
            current.buffered_at = ready.then(|| Instant::now() + Duration::from_millis(500));
        }
        let mut notes = vec![Note::Player("CurrentItemDidChange"), Note::Item(item, "ItemBecameCurrent")];
        if ready {
            notes.extend([
                Note::Item(item, "ReadyForInspection"),
                Note::Item(item, "DurationChanged"),
                Note::Item(item, "DimensionsChanged"),
                Note::Item(item, "TracksChanged"),
            ]);
        } else {
            notes.extend([
                Note::Item(item, "FailedToBecomeReadyForInspection"),
                Note::Item(item, "FailedToBecomeReadyForPlayback"),
            ]);
        }
        self.post_media_notes(port, notes);
        0
    }

    fn remove_media_item(&mut self, port: u32, item: u64) {
        let server = self.media_server.as_mut().unwrap();
        let player = server.players.get_mut(&port).unwrap();
        let was_current = player.queue.first() == Some(&item);
        player.queue.retain(|&queued| queued != item);
        if was_current {
            let rate = player.rate;
            let next = player.queue.first().copied();
            if let Some(next) = next.and_then(|next| server.items.get_mut(&next)) {
                next.since = (rate > 0.0).then(Instant::now);
            }
            self.post_media_notes(port, [Note::Item(item, "ItemStoppedBeingCurrent"), Note::Player("CurrentItemDidChange")]);
        }
    }

    fn set_media_player_property(&mut self, port: u32, key: &str, value: Option<plist::Value>) {
        if key == "ActionAtEnd" {
            // MediaPlayer reads this back when deciding how to finish playback.
            if let Some(plist::Value::String(action)) = value {
                let server = self.media_server.as_mut().unwrap();
                server.players.get_mut(&port).unwrap().action_at_end = Some(action);
            }
            return;
        }
        if key != "Server_Rate" {
            return;
        }
        let Some(rate) = value.and_then(|value| value.as_real().or_else(|| value.as_signed_integer().map(|v| v as f64)))
        else {
            return;
        };
        let server = self.media_server.as_mut().unwrap();
        let now = Instant::now();
        let player = server.players.get_mut(&port).unwrap();
        let old = player.rate;
        player.rate = rate as f32;
        if let Some(item) = player.queue.first().and_then(|id| server.items.get_mut(id)) {
            item.position = item.time(old, now);
            item.since = (rate > 0.0 && !item.ended).then_some(now);
        }
        if old != rate as f32 {
            self.post_media_notes(port, [Note::Player("RateDidChange")]);
        }
    }

    fn media_player_property(&self, port: u32, key: &str) -> Result<plist::Value, i32> {
        let server = self.media_server.as_ref().unwrap();
        let player = &server.players[&port];
        match key {
            "Server_Rate" | "Rate" => Ok(plist::Value::Real(f64::from(player.rate))),
            "ActionAtEnd" => player.action_at_end.clone().map(plist::Value::String).ok_or(VALUE_NOT_AVAILABLE),
            _ => Err(VALUE_NOT_AVAILABLE),
        }
    }

    fn media_item_property(&self, id: u64, key: &str) -> Result<plist::Value, i32> {
        let server = self.media_server.as_ref().unwrap();
        let item = server.items.get(&id).ok_or(VALUE_NOT_AVAILABLE)?;
        let info = item.info.ok_or(VALUE_NOT_AVAILABLE)?;
        let rate = server.player_of(id).map_or(0.0, |port| server.players[&port].rate);
        match key {
            "Server_Duration" | "Duration" => Ok(time_value(info.duration as i64, info.timescale)),
            "CurrentTime" => Ok(seconds_value(item.time(rate, Instant::now()))),
            "Server_Dimensions" | "Dimensions" | "PresentationSize" => {
                let mut size = plist::Dictionary::new();
                size.insert("Width".into(), plist::Value::Real(f64::from(info.width)));
                size.insert("Height".into(), plist::Value::Real(f64::from(info.height)));
                Ok(size.into())
            }
            "TrackIDArray" => Ok(plist::Value::Array(
                [info.has_video, info.has_audio]
                    .into_iter()
                    .zip(1..)
                    .filter(|(present, _)| *present)
                    .map(|(_, track)| plist::Value::Integer(track.into()))
                    .collect(),
            )),
            "BasicsReadyForInspection" | "HasEnabledVideo" | "PlaybackLikelyToKeepUp" | "PlaybackBufferFull" => {
                Ok(plist::Value::Boolean(true))
            }
            "CanPlayFastForward" | "CanPlayFastReverse" | "CanPlayReverse" | "CanPlaySlowForward"
            | "CanPlaySlowReverse" | "CanStepForward" | "CanStepBackward" => Ok(plist::Value::Boolean(false)),
            _ => Err(VALUE_NOT_AVAILABLE),
        }
    }

    /// Track 1 is the video and track 2 the sound, as `TrackIDArray` lists them.
    fn media_track_property(&self, id: u64, track: u32, key: &str) -> Result<plist::Value, i32> {
        let server = self.media_server.as_ref().unwrap();
        let info = server.items.get(&id).and_then(|item| item.info).ok_or(VALUE_NOT_AVAILABLE)?;
        let video = match track {
            1 if info.has_video => true,
            2 if info.has_audio => false,
            _ => return Err(VALUE_NOT_AVAILABLE),
        };
        match key {
            "MediaType" => Ok(plist::Value::Integer(i64::from(u32::from_be_bytes(if video { *b"vide" } else { *b"soun" })).into())),
            "Enabled" => Ok(plist::Value::Boolean(true)),
            "Dimensions" if video => {
                let mut size = plist::Dictionary::new();
                size.insert("Width".into(), plist::Value::Real(f64::from(info.width)));
                size.insert("Height".into(), plist::Value::Real(f64::from(info.height)));
                Ok(size.into())
            }
            _ => Err(VALUE_NOT_AVAILABLE),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn media_property_reply(
        &mut self,
        reply: u32,
        id: u32,
        key: &str,
        value: Result<plist::Value, i32>,
        out_of_line: bool,
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if self.media_server.as_ref().unwrap().trace {
            media_trace!("   copy {key} -> {value:?}");
        }
        let value = match value {
            Ok(value) => value,
            Err(status) => {
                self.media_status(reply, id, status);
                return Ok(());
            }
        };
        let mut data = Vec::new();
        value.to_writer_binary(&mut data).map_err(|_| SEND_INVALID_DATA)?;
        let length = data.len() as u32;
        if out_of_line {
            let address = vm.allocate(memory, length, 3).map_err(|_| SEND_TIMED_OUT)?;
            if !memory.write_raw(address, &data) {
                let _ = vm.deallocate(memory, address, length);
                return Err(SEND_INVALID_DATA);
            }
            let mut packet = media_header(0x8000_1200, reply, id);
            packet.extend(1u32.to_le_bytes());
            packet.extend(address.to_le_bytes());
            packet.extend(length.to_le_bytes());
            packet.extend([1, 1, 0, 1]);
            packet.extend(NDR);
            packet.extend(length.to_le_bytes());
            self.send_media_reply(reply, packet);
        } else {
            if data.len() > 0x400 {
                self.media_status(reply, id, VALUE_NOT_AVAILABLE);
                return Ok(());
            }
            let mut packet = media_header(0x1200, reply, id);
            packet.extend(NDR);
            packet.extend(0u32.to_le_bytes());
            packet.extend(length.to_le_bytes());
            packet.extend(&data);
            packet.resize(padded(packet.len()), 0);
            self.send_media_reply(reply, packet);
        }
        Ok(())
    }

    fn fetch_media_note(&mut self, reply: u32, id: u32) {
        let server = self.media_server.as_mut().unwrap();
        let wanted = match id {
            PLAYER_NOTIFICATION => PLAYER_KIND,
            ITEM_NOTIFICATION => ITEM_KIND,
            _ => 0,
        };
        let first = server.notes.front();
        let note = if wanted != 0 && note_kind(first.map(|(_, note)| note)) == wanted {
            server.notes.pop_front()
        } else {
            None
        };
        // The client posts what it fetches on the player it was told of, so the next
        // notification is named here only if it concerns the same player.
        let next = match (server.notes.front(), &note) {
            (Some((next, kind)), Some((port, _))) if next == port => note_kind(Some(kind)),
            _ => 0,
        };
        let trace = server.trace;
        let mut packet = media_header(0x1200, reply, id);
        packet.extend(NDR);
        match note {
            Some((port, Note::Player(name))) => {
                if trace {
                    media_trace!(" -> player {name}");
                }
                let player = server.players.get(&port).map_or(0, |player| player.id);
                packet.extend(0u32.to_le_bytes());
                packet.extend(next.to_le_bytes());
                packet.extend(player.to_le_bytes());
                append_mig_string(&mut packet, name);
            }
            Some((_, Note::Item(item, name))) => {
                if trace {
                    media_trace!(" -> item {item} {name}");
                }
                let client = server.items.get(&item).map_or(0, |item| item.client);
                packet.extend(0u32.to_le_bytes());
                packet.extend(next.to_le_bytes());
                packet.extend(item.to_le_bytes());
                packet.extend(u64::from(client).to_le_bytes());
                append_mig_string(&mut packet, name);
            }
            None if id == MORE_NOTIFICATIONS => {
                packet.extend(0u32.to_le_bytes());
                packet.extend(0u32.to_le_bytes());
            }
            None => packet.extend((VALUE_NOT_AVAILABLE as u32).to_le_bytes()),
        }
        if next == 0 {
            server.signalled = false;
        }
        self.send_media_reply(reply, packet);
        if next == 0 {
            self.signal_media_notes();
        }
    }

    fn media_status(&mut self, reply: u32, id: u32, status: i32) {
        let mut packet = media_header(0x1200, reply, id);
        packet.extend(NDR);
        packet.extend((status as u32).to_le_bytes());
        self.send_media_reply(reply, packet);
    }

    fn send_media_reply(&mut self, reply: u32, mut packet: Vec<u8>) {
        let size = packet.len() as u32;
        packet[4..8].copy_from_slice(&size.to_le_bytes());
        self.enqueue(reply, packet);
    }
}

fn note_kind(note: Option<&Note>) -> u32 {
    match note {
        Some(Note::Player(_)) => PLAYER_KIND,
        Some(Note::Item(..)) => ITEM_KIND,
        None => 0,
    }
}

fn media_header(bits: u32, reply: u32, id: u32) -> Vec<u8> {
    [bits, 0, 0, reply, 0, id + 100].into_iter().flat_map(u32::to_le_bytes).collect()
}

fn padded(length: usize) -> usize {
    (length + 3) & !3
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from(word(data, at)) | u64::from(word(data, at + 4)) << 32
}

/// A MIG variable-length string: an offset word, a count with the terminator, the characters.
fn mig_string(data: &[u8], at: usize) -> Option<String> {
    let count = u32::from_le_bytes(data.get(at + 4..at + 8)?.try_into().ok()?) as usize;
    let chars = data.get(at + 8..at + 8 + count)?;
    let end = chars.iter().position(|&byte| byte == 0).unwrap_or(chars.len());
    String::from_utf8(chars[..end].to_vec()).ok()
}

fn append_mig_string(packet: &mut Vec<u8>, text: &str) {
    let count = text.len() as u32 + 1;
    packet.extend(0u32.to_le_bytes());
    packet.extend(count.to_le_bytes());
    packet.extend(text.as_bytes());
    packet.push(0);
    packet.resize(padded(packet.len()), 0);
}

/// A property value sent inline: a length and a binary property list.
fn inline_value(data: &[u8], at: usize) -> Option<plist::Value> {
    let length = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
    let bytes = data.get(at + 4..at + 4 + length)?;
    plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()
}

/// The guest path of a `file:` URL.
fn guest_path(url: &[u8]) -> Option<Vec<u8>> {
    let rest = url.strip_prefix(b"file://")?;
    let rest = rest.strip_prefix(b"localhost").unwrap_or(rest);
    if !rest.starts_with(b"/") {
        return None;
    }
    let mut path = Vec::with_capacity(rest.len());
    let mut bytes = rest.iter().copied();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            path.push((high * 16 + low) as u8);
        } else {
            path.push(byte);
        }
    }
    Some(path)
}

/// A CMTime as CMTimeCopyAsDictionary writes it.
fn time_value(value: i64, timescale: u32) -> plist::Value {
    let mut time = plist::Dictionary::new();
    time.insert("value".into(), plist::Value::Integer(value.into()));
    time.insert("timescale".into(), plist::Value::Integer(i64::from(timescale).into()));
    time.insert("flags".into(), plist::Value::Integer(1.into()));
    time.insert("epoch".into(), plist::Value::Integer(0.into()));
    time.into()
}

fn seconds_value(seconds: f64) -> plist::Value {
    time_value((seconds * 600.0).round() as i64, 600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_name_guest_paths() {
        assert_eq!(
            guest_path(b"file://localhost/Applications/Spy%20Mouse.app/intro.mp4").unwrap(),
            b"/Applications/Spy Mouse.app/intro.mp4"
        );
        assert_eq!(guest_path(b"file:///var/a.m4v").unwrap(), b"/var/a.m4v");
        assert!(guest_path(b"http://example.com/a.mp4").is_none());
    }

    #[test]
    fn mig_strings_round_trip() {
        let mut packet = Vec::new();
        append_mig_string(&mut packet, "DidPlayToTheEnd");
        assert_eq!(packet.len() % 4, 0);
        assert_eq!(mig_string(&packet, 0).unwrap(), "DidPlayToTheEnd");
    }
}
