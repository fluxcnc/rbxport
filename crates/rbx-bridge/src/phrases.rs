//! Hot cues from the phrase analysis stored in each track's .EXT file.
use super::{json, Library, Path, Result, Value};
use rbl_anlz::phrase::SongStructure;

const MASK: [u8; 19] = [
    0xCB, 0xE1, 0xEE, 0xFA, 0xE5, 0xEE, 0xAD, 0xEE, 0xE9, 0xD2, 0xE9, 0xEB, 0xE1, 0xE9, 0xF3, 0xE8, 0xE9, 0xF4, 0xE1,
];

/// The phrases, including the masked form that leaves its six unused bytes at zero, which rbl_anlz does not read.
fn structure(bytes: &[u8]) -> Option<SongStructure> {
    if let Some(s) = rbl_anlz::parse(bytes).ok()?.song_structure() {
        return Some(s);
    }
    let word = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
    let mut at = word(4)?;
    while bytes.get(at..at + 4)? != b"PSSI" {
        at += word(at + 8).filter(|n| *n >= 12)?;
    }
    let mut raw = bytes.get(at + 12..at + word(at + 8)?)?.to_vec();
    let count = *raw.get(5)?;
    for (i, b) in raw.get_mut(6..)?.iter_mut().enumerate() {
        if !(2..8).contains(&i) {
            *b ^= MASK[i % MASK.len()].wrapping_add(count);
        }
    }
    let split = raw.len().min(20);
    rbl_anlz::Section::new(b"PSSI", raw[..split].to_vec(), raw[split..].to_vec()).as_song_structure()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Intro,
    Break,
    Drop,
    Other,
}

fn part(label: &str) -> Part {
    match label.split(' ').next().unwrap_or("") {
        "INTRO" => Part::Intro,
        "DOWN" | "BRIDGE" => Part::Break,
        "CHORUS" => Part::Drop,
        _ => Part::Other,
    }
}

/// Up to `room` cues as (name, colour, 1-based beat), in track order.
/// A run of phrases of one kind is one section. The intro comes first, then drops that follow a
/// breakdown with that breakdown, then the longest sections.
fn choose(phrases: &[(u16, &str)], end: u16, room: usize) -> Vec<(&'static str, u8, u16)> {
    let mut runs: Vec<(Part, u16, u16)> = vec![];
    for (i, (beat, label)) in phrases.iter().enumerate() {
        let stop = phrases.get(i + 1).map_or(end.max(*beat), |p| p.0);
        match runs.last_mut() {
            Some(last) if last.0 == part(label) => last.2 = stop,
            _ => runs.push((part(label), *beat, stop)),
        }
    }
    let first_drop = runs.iter().position(|r| r.0 == Part::Drop);
    let mut ranked: Vec<(usize, u32, usize)> = vec![];
    for (i, (kind, from, to)) in runs.iter().enumerate() {
        let next_drop = runs[i + 1..].iter().take(2).any(|r| r.0 == Part::Drop);
        let after_break = runs[i.saturating_sub(2)..i].iter().any(|r| r.0 == Part::Break);
        let rank = match kind {
            Part::Intro if i == 0 => 0,
            Part::Drop if Some(i) == first_drop => 1,
            Part::Drop if after_break => 2,
            Part::Break if next_drop => 2,
            Part::Drop | Part::Break => 3,
            _ => continue,
        };
        ranked.push((rank, u32::MAX - u32::from(to.saturating_sub(*from)), i));
    }
    ranked.sort_unstable();
    ranked.truncate(room);
    ranked.sort_unstable_by_key(|r| r.2);
    ranked.iter().map(|&(_, _, i)| match runs[i].0 {
        Part::Intro => ("Intro", 22, runs[i].1),
        Part::Break => ("Breakdown", 1, runs[i].1),
        _ => ("Drop", 43, runs[i].1),
    }).collect()
}

pub fn handle(db: Library, l: &rbl_index::Library, q: &Value, dest: &Path) -> Result<Value> {
    let share = db.location().share_root.clone();
    let mut seen = std::collections::HashSet::new();
    let (mut items, mut rows, mut counts) = (vec![], vec![], std::collections::BTreeMap::<String, usize>::new());
    for id in q["ids"].as_array().ok_or("Missing IDs")? {
        let id = id.as_str().ok_or("Expected track ID")?;
        if !seen.insert(id) {
            continue;
        }
        let i = l.row_of(id).ok_or_else(|| format!("Unknown track {id}"))? as usize;
        let plan = || -> Result<std::result::Result<Vec<Value>, &'static str>> {
            let Ok(dat) = rbl_anlz::resolve(&share, l.analysis_path.get(i)) else { return Ok(Err("no_phrases")) };
            let Ok(ext) = std::fs::read(rbl_anlz::sibling(&dat, "EXT")) else { return Ok(Err("no_phrases")) };
            let Some(s) = structure(&ext).filter(|s| !s.phrases.is_empty()) else { return Ok(Err("no_phrases")) };
            let beats = rbl_anlz::parse(&std::fs::read(&dat)?)?.beat_grid().unwrap_or_default();
            // Phrases are stored as beat numbers, so a grid made later at another tempo no longer fits them.
            let (n, end) = (beats.len(), usize::from(s.end_beat));
            if end > n + 8 || end * 10 < n * 7 {
                return Ok(Err("phrases_do_not_match_grid"));
            }
            let cues = super::cues::read(&db, id)?;
            let hot: Vec<&Value> = cues["cues"].as_array().ok_or("No cues")?.iter().filter(|c| c["pad"].is_string()).collect();
            let mut pads = ["A", "B", "C", "D", "E", "F", "G", "H"].into_iter()
                .filter(|p| !hot.iter().any(|c| c["pad"] == *p)).collect::<Vec<_>>().into_iter();
            let phrases: Vec<(u16, &str)> = s.phrases.iter().map(|p| (p.beat, p.label)).collect();
            let mut out = vec![];
            for (name, color, beat) in choose(&phrases, s.end_beat, pads.len()) {
                let Some(b) = usize::from(beat).checked_sub(1).and_then(|b| beats.get(b)) else { continue };
                let near = |c: &&Value| c["position_ms"].as_u64().is_some_and(|ms| ms.abs_diff(u64::from(b.time_ms)) < 200);
                if hot.iter().any(|c| near(&c)) {
                    continue;
                }
                let Some(pad) = pads.next() else { break };
                out.push(json!({"track_id":id,"position_ms":b.time_ms,"pad":pad,"comment":name,"color":color}));
            }
            Ok(if out.is_empty() { Err("nothing_to_add") } else { Ok(out) })
        };
        let mut row = json!({"track_id":id,"artist":l.artist_name(i as u32),"title":l.title.get(i)});
        let status = match plan() {
            Ok(Ok(cues)) => {
                row["cues"] = cues.iter().map(|c| {
                    let s = c["position_ms"].as_u64().unwrap_or(0) / 1000;
                    json!(format!("{} {} {}:{:02}", c["pad"].as_str().unwrap_or(""), c["comment"].as_str().unwrap_or(""), s / 60, s % 60))
                }).collect();
                items.extend(cues);
                "ready"
            }
            Ok(Err(why)) => why,
            Err(e) => {
                row["error"] = json!(e.to_string());
                "error"
            }
        };
        *counts.entry(status.into()).or_default() += 1;
        row["status"] = json!(status);
        rows.push(row);
    }
    let summary = json!({"tracks":rows.len(),"by_status":counts,"cues":items.len()});
    if items.is_empty() {
        return Ok(json!({"summary":summary,"rows":rows,"cues":0}));
    }
    let r = super::cues::handle(db, &json!({"op":"cue_bulk_create","items":items,"commit":q["commit"],"token":q["token"]}), dest)?;
    if q["commit"] == true {
        return Ok(json!({"summary":summary,"complete":r["complete"],"applied":r["completed"].as_array().map_or(0, Vec::len),
            "failed":r["failed"],"remaining":r["remaining"],"completed":r["completed"],"backup_directory":r["backup_directory"]}));
    }
    Ok(json!({"summary":summary,"rows":rows,"preview_token":r["preview_token"]}))
}

#[test]
fn sections_become_cues() {
    let p = [(1, "INTRO 1"), (33, "UP 1"), (97, "CHORUS 1"), (129, "CHORUS 2"), (161, "DOWN"), (193, "UP 3"), (225, "CHORUS 1"), (289, "OUTRO 1")];
    assert_eq!(choose(&p, 320, 8), [("Intro", 22, 1), ("Drop", 43, 97), ("Breakdown", 1, 161), ("Drop", 43, 225)]);
    assert_eq!(choose(&p, 320, 2), [("Intro", 22, 1), ("Drop", 43, 97)]);
    assert!(choose(&p, 320, 0).is_empty());
}

#[test]
fn reads_phrases_masked_around_zeros() {
    let mut raw = vec![0, 0, 0, 24, 0, 2];
    let mut body = vec![0u8; 14 + 48];
    body[1] = 1; // high mood
    body[9] = 64; // end beat
    for (n, (beat, kind)) in [(1u8, 1u8), (33, 5)].iter().enumerate() {
        let at = 14 + n * 24;
        (body[at + 1], body[at + 3], body[at + 5]) = (n as u8 + 1, *beat, *kind);
    }
    for (i, b) in body.iter_mut().enumerate().filter(|(i, _)| !(2..8).contains(i)) {
        *b ^= MASK[i % 19].wrapping_add(2);
    }
    raw.extend(body);
    let mut file = b"PMAI".to_vec();
    file.extend(28u32.to_be_bytes());
    file.extend((28 + 12 + raw.len() as u32).to_be_bytes());
    file.resize(28, 0);
    file.extend(b"PSSI");
    file.extend(32u32.to_be_bytes());
    file.extend((12 + raw.len() as u32).to_be_bytes());
    file.extend(raw);
    let s = structure(&file).unwrap();
    assert_eq!((s.end_beat, s.phrases[1].beat, s.phrases[1].label), (64, 33, "CHORUS 2"));
}
