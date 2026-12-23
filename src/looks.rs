use crate::model::{Agent, Status};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, btree_map::Entry as MapEntry},
    fs::File,
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

const COUNT: usize = 10 * 8 * 16 * 6;

fn hash(text: &str) -> u32 {
    let mut h = 0x811c9dc5_u32;
    for byte in text.bytes() {
        h = (h ^ u32::from(byte)).wrapping_mul(0x01000193);
    }
    h = (h ^ (h >> 16)).wrapping_mul(0x85ebca6b);
    h = (h ^ (h >> 13)).wrapping_mul(0xc2b2ae35);
    h ^ (h >> 16)
}

#[derive(Default)]
struct Visible {
    color: [u32; 10],
    shape: [u32; 8],
    head: [u32; 16],
    color_shape: [[u32; 8]; 10],
    color_head: [[u32; 16]; 10],
    shape_head: [[u32; 16]; 8],
    all_three: [[[u32; 16]; 8]; 10],
}

impl Visible {
    fn parts(look: usize) -> (usize, usize, usize) {
        (look % 10, look / 10 % 8, look / 80 % 16)
    }

    fn add(&mut self, look: usize) {
        let (color, shape, head) = Self::parts(look);
        self.color[color] += 1;
        self.shape[shape] += 1;
        self.head[head] += 1;
        self.color_shape[color][shape] += 1;
        self.color_head[color][head] += 1;
        self.shape_head[shape][head] += 1;
        self.all_three[color][shape][head] += 1;
    }

    fn cost(&self, look: usize) -> u32 {
        let (color, shape, head) = Self::parts(look);
        // A match on all three attributes occurs in each pair count, so count it once.
        let pairs = self.color_shape[color][shape]
            + self.color_head[color][head]
            + self.shape_head[shape][head]
            - 2 * self.all_three[color][shape][head];
        // Only free looks are scored, so there is no exact-match penalty.
        50 * pairs + 4 * self.color[color] + 2 * self.head[head] + self.shape[shape]
    }
}

fn pick(name: &str, visible: &Visible, used: &[bool; COUNT], roll: u64) -> usize {
    let hashed = |attempt| hash(&format!("{name}#{roll}#{attempt}")) as usize % COUNT;
    let first = hashed(0);
    let mut best = (u32::MAX, first);
    let candidates = std::iter::once(first)
        .chain((1..64).map(hashed))
        .chain((1..COUNT).map(|offset| (first + offset) % COUNT));
    for look in candidates.filter(|&look| !used[look]) {
        let cost = visible.cost(look);
        if cost < best.0 {
            best = (cost, look);
        }
        if cost == 0 {
            break;
        }
    }
    debug_assert_ne!(best.0, u32::MAX);
    best.1
}

type Key = (String, String);
type Row = (Option<Key>, Entry);

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Entry {
    look: u32,
    roll: u64,
    seen: NaiveDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    Type,
    Think,
    Wait,
    Cheer,
    Sleep,
    Error,
    Rest,
}

struct Active {
    agent: Agent,
    changed: Instant,
    finished: Option<Instant>,
}

impl Active {
    fn update(&mut self, agent: &Agent, now: Instant) {
        let old = &self.agent;
        if old.doing != agent.doing
            || old.prompt != agent.prompt
            || old.context != agent.context
            || old.output != agent.output
            || old.turns != agent.turns
        {
            self.changed = now;
        }
        if old.status == Status::Working && matches!(agent.status, Status::Done | Status::Idle) {
            self.finished = Some(now);
        } else if !matches!(agent.status, Status::Done | Status::Idle) {
            self.finished = None;
        }
        self.agent = agent.clone();
    }
}

#[derive(Default)]
pub struct Robots {
    entries: BTreeMap<Key, Entry>,
    retired: BTreeMap<u32, NaiveDate>,
    active: BTreeMap<Key, Active>,
    file: Option<PathBuf>,
    pending: bool,
    failed: bool,
}

impl Robots {
    #[cfg(test)]
    pub fn has_file(&self) -> bool {
        self.file.is_some()
    }

    pub fn open(file: PathBuf) -> Self {
        let loaded = match File::open(&file) {
            Ok(input) => serde_json::from_reader::<_, Vec<Row>>(input).ok(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => None,
        };
        let mut robots = Self {
            file: Some(file),
            ..Self::default()
        };
        let Some(loaded) = loaded else {
            eprintln!("bot-deck: could not load robot looks; starting empty");
            return robots;
        };
        let mut used = [false; COUNT];
        for (key, entry) in loaded {
            let look = entry.look as usize;
            if look >= COUNT || used[look] {
                robots.pending = true;
                continue;
            }
            match key {
                Some(key) => match robots.entries.entry(key) {
                    MapEntry::Vacant(slot) => {
                        slot.insert(entry);
                    }
                    MapEntry::Occupied(_) => {
                        robots.pending = true;
                        continue;
                    }
                },
                None => {
                    robots.retired.insert(entry.look, entry.seen);
                }
            }
            used[look] = true;
        }
        robots
    }

    pub fn sync<'a>(
        &mut self,
        agents: impl IntoIterator<Item = (&'a str, &'a Agent)>,
        now: Instant,
        today: NaiveDate,
    ) {
        let mut previous = std::mem::take(&mut self.active);
        for (machine, agent) in agents {
            let key = (machine.to_owned(), agent.id.clone());
            let active = match previous.remove(&key) {
                Some(mut active) => {
                    active.update(agent, now);
                    active
                }
                None => Active {
                    agent: agent.clone(),
                    changed: now,
                    finished: None,
                },
            };
            self.active.insert(key, active);
        }

        let mut visible = Visible::default();
        let mut new = Vec::new();
        for (key, active) in &self.active {
            if let Some(entry) = self.entries.get_mut(key) {
                visible.add(entry.look as usize);
                if entry.seen < today {
                    entry.seen = today;
                    self.pending = true;
                }
            } else {
                new.push((key.clone(), active.agent.name.clone()));
            }
        }

        if !new.is_empty() {
            let mut used = self.used();
            for (key, name) in new {
                let look = self.allocate(&name, &visible, &mut used, 0);
                self.entries.insert(
                    key,
                    Entry {
                        look,
                        roll: 0,
                        seen: today,
                    },
                );
                visible.add(look as usize);
                self.pending = true;
            }
        }
        self.flush();
    }

    pub fn forget(&mut self, mut visible: impl FnMut(&str) -> bool) {
        self.active.retain(|(machine, _), _| visible(machine));
    }

    fn used(&self) -> [bool; COUNT] {
        let mut used = [false; COUNT];
        for look in self
            .entries
            .values()
            .map(|entry| entry.look)
            .chain(self.retired.keys().copied())
        {
            used[look as usize] = true;
        }
        used
    }

    fn allocate(
        &mut self,
        name: &str,
        visible: &Visible,
        used: &mut [bool; COUNT],
        roll: u64,
    ) -> u32 {
        if self.entries.len() + self.retired.len() == COUNT {
            return self.evict_oldest_hidden();
        }
        let look = pick(name, visible, used, roll);
        used[look] = true;
        look as u32
    }

    fn evict_oldest_hidden(&mut self) -> u32 {
        let hidden = self
            .entries
            .iter()
            .filter(|(key, _)| !self.active.contains_key(*key))
            .min_by_key(|(_, entry)| entry.seen);
        let retired = self.retired.iter().min_by_key(|(_, seen)| *seen);
        if let Some((&look, &seen)) = retired
            && hidden.is_none_or(|(_, entry)| seen <= entry.seen)
        {
            self.retired.remove(&look);
            return look;
        }
        // The server permits at most 6,400 visible agents.
        let (key, _) = hidden.expect("a full store has a hidden look");
        let key = key.clone();
        self.entries
            .remove(&key)
            .expect("hidden entry still exists")
            .look
    }

    fn flush(&mut self) {
        if let Some(file) = &self.file
            && self.pending
        {
            let assigned = self.entries.iter().map(|(key, &entry)| (Some(key), entry));
            let retired = self.retired.iter().map(|(&look, &seen)| {
                (
                    None,
                    Entry {
                        look,
                        roll: 0,
                        seen,
                    },
                )
            });
            let rows: Vec<_> = assigned.chain(retired).collect();
            let failed = crate::server::persist(file, &rows).is_err();
            if failed && !self.failed {
                eprintln!("bot-deck: could not persist robot looks");
            }
            self.failed = failed;
            self.pending = failed;
        }
    }

    pub fn redraw(&mut self, machine: &str, id: &str, today: NaiveDate) -> Option<u32> {
        let key = (machine.to_owned(), id.to_owned());
        let name = self.active.get(&key)?.agent.name.clone();
        let previous = *self.entries.get(&key)?;
        let roll = previous.roll.wrapping_add(1);
        let mut visible = Visible::default();
        for key in self.active.keys() {
            visible.add(self.entries[key].look as usize);
        }
        let look = self.allocate(&name, &visible, &mut self.used(), roll);
        let seen = previous.seen.max(today);
        self.entries.insert(key, Entry { look, roll, seen });
        // The previous drawing has appeared too. Reserve it until the store fills.
        self.retired.insert(previous.look, seen);
        self.pending = true;
        self.flush();
        Some(look)
    }

    pub fn appearance(
        &self,
        machine: &str,
        agent: &Agent,
        status: Status,
        now: Instant,
        demo: bool,
    ) -> (u32, Act) {
        let key = (machine.to_owned(), agent.id.clone());
        let active = self.active.get(&key);
        let look = self.entries.get(&key).map_or(0, |entry| entry.look);
        let act = match status {
            Status::Stale => Act::Error,
            Status::Blocked => Act::Wait,
            Status::Working if demo && agent.id == "atlas" => Act::Type,
            Status::Working if demo => Act::Think,
            Status::Working
                if active.is_none_or(|active| {
                    now.duration_since(active.changed) < Duration::from_secs(20)
                }) =>
            {
                Act::Type
            }
            Status::Working => Act::Think,
            Status::Done if demo => Act::Cheer,
            Status::Done | Status::Idle
                if active
                    .and_then(|active| active.finished)
                    .is_some_and(|finished| {
                        now.duration_since(finished) < Duration::from_secs(30)
                    }) =>
            {
                Act::Cheer
            }
            Status::Done | Status::Idle => Act::Sleep,
            Status::Unknown => Act::Rest,
        };
        (look, act)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_pick_match_vectors() {
        for (name, expected) in [
            ("Atlas", 4138017427),
            ("Pixel", 643563927),
            ("Quill", 175460132),
        ] {
            assert_eq!(hash(name), expected);
        }
        let mut visible = Visible::default();
        let mut used = [false; COUNT];
        for (name, expected) in [
            ("Atlas", 6113),
            ("Pixel", 6184),
            ("Nova", 2099),
            ("Comet", 4305),
            ("Orbit", 3962),
            ("Ember", 6618),
            ("Quill", 727),
        ] {
            let look = pick(name, &visible, &used, 0);
            assert_eq!(look, expected);
            visible.add(look);
            used[look] = true;
        }
    }

    #[test]
    fn exhaustive_pick_can_improve_on_a_nonzero_hashed_candidate() {
        let name = "Atlas";
        let mut visible = Visible::default();
        visible.add(0);
        let hashed: Vec<_> = (0..64)
            .map(|attempt| hash(&format!("{name}#0#{attempt}")) as usize % COUNT)
            .collect();
        let worse = *hashed
            .iter()
            .find(|&&look| look != 0 && visible.cost(look) > 1)
            .unwrap();
        let better = (1..COUNT)
            .find(|look| !hashed.contains(look) && visible.cost(*look) == 1)
            .unwrap();
        let mut used = [true; COUNT];
        used[worse] = false;
        used[better] = false;
        assert_eq!(pick(name, &visible, &used, 0), better);
    }
}
