//! Beat grids: list them for the downbeat detector, and move beat 1 with rbxport's own grid edit.
use super::{json, Library, Path, Result, Value, Writer};
use rbl_anlz::grid::{apply_with_duration, Edit};
use std::path::PathBuf;

/// Path, old bytes, new bytes.
pub type Files = Vec<(PathBuf, Vec<u8>, Vec<u8>)>;

pub struct Change<'a> {
    pub id: &'a str,
    pub bpm: u32,
    pub expected: u32,
    pub relative: String,
    pub files: Files,
}

/// Backs up every file, then saves each track's files and row together. A refused row restores its files.
pub fn save(db: Library, dest: &Path, folder: &str, changes: &[Change]) -> Result<(usize, Option<(String, String)>)> {
    for c in changes {
        let keep = dest.join(folder).join(c.id);
        std::fs::create_dir_all(&keep)?;
        for (path, old, _) in &c.files {
            let copy = keep.join(path.file_name().ok_or("Bad path")?);
            if !copy.exists() {
                std::fs::write(copy, old)?;
            }
        }
    }
    let loc = db.location().clone();
    drop(db);
    let replace = |path: &Path, bytes: &[u8]| -> std::io::Result<()> {
        let temp = path.with_extension("mcp-tmp");
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, path)
    };
    let mut writer = Writer::open(loc, dest)?;
    for (n, c) in changes.iter().enumerate() {
        let saved = (|| -> Result<()> {
            for (path, _, new) in &c.files {
                replace(path, new)?;
            }
            writer.save_grid_revision_if_current(c.id, c.bpm, c.expected, &c.relative)?;
            Ok(())
        })();
        if let Err(e) = saved {
            for (path, old, _) in &c.files {
                replace(path, old)?;
            }
            return Ok((n, Some((c.id.to_string(), e.to_string()))));
        }
    }
    Ok((changes.len(), None))
}

pub fn handle(db: Library, l: &rbl_index::Library, q: &Value, dest: &Path) -> Result<Value> {
    let share = db.location().share_root.clone();
    if q["op"] == "downbeat_grids" {
        let mut rows = vec![];
        for id in q["ids"].as_array().ok_or("Missing IDs")? {
            let id = id.as_str().ok_or("Expected track ID")?;
            let i = l.row_of(id).ok_or_else(|| format!("Unknown track {id}"))? as usize;
            let mut r = json!({"id":id,"title":l.title.get(i),"artist":l.artist_name(i as u32),
                "bpm":l.bpm_x100[i] as f64/100.,"locked":l.analysis_locked(i),"path":l.current_audio_path_of(id)});
            let read = || -> Result<Value> {
                let dat = rbl_anlz::resolve(&share, l.analysis_path.get(i))?;
                let beats = rbl_anlz::parse(&std::fs::read(dat)?)?.beat_grid().unwrap_or_default();
                Ok(beats.iter().map(|b| json!([b.beat_number, b.time_ms])).collect())
            };
            match read() {
                Ok(beats) => r["beats"] = beats,
                Err(e) => r["error"] = json!(e.to_string()),
            }
            rows.push(r);
        }
        return Ok(json!({"tracks":rows}));
    }
    let items = q["items"].as_array().filter(|a| (1..=100).contains(&a.len())).ok_or("Supply 1 to 100 tracks")?;
    let mut hash = blake3::Hasher::new();
    let mut seen = std::collections::HashSet::new();
    let (mut changes, mut plan) = (vec![], vec![]);
    for item in items {
        let id = item["track_id"].as_str().ok_or("Expected track ID")?;
        let halves = item["move_beats"].as_f64().map(|m| m * 2.0)
            .filter(|h| h.fract() == 0.0 && (1.0..=7.0).contains(h)).ok_or("move_beats must be 0.5 to 3.5")? as usize;
        if !seen.insert(id) {
            return Err(format!("Duplicate track {id}").into());
        }
        let i = l.row_of(id).ok_or_else(|| format!("Unknown track {id}"))? as usize;
        if l.analysis_locked(i) {
            return Err(format!("{} is analysis-locked. Unlock it in rbxport first.", l.title.get(i)).into());
        }
        let relative = l.analysis_path.get(i).to_string();
        let dat = rbl_anlz::resolve(&share, &relative)?;
        let ext = rbl_anlz::sibling(&dat, "EXT");
        let old_dat = std::fs::read(&dat)?;
        let parsed = rbl_anlz::parse(&old_dat)?;
        let beats = parsed.beat_grid().unwrap_or_default();
        let one = beats.iter().position(|b| b.beat_number == 1).ok_or("Track has no beat grid")?;
        let (a, b) = beats.get(one + halves / 2).zip(beats.get(one + halves.div_ceil(2))).ok_or("Beat grid is too short")?;
        let time_ms = (a.time_ms + b.time_ms) / 2;
        let next = if halves % 2 == 0 {
            // Only the count changes: every beat keeps its time.
            let mut same = beats.clone();
            for b in &mut same {
                b.beat_number = (b.beat_number + 3 - (halves / 2) as u16) % 4 + 1;
            }
            same
        } else {
            // The stored length is in whole seconds, so allow beats up to the last one there now.
            let end = (l.length_sec[i] * 1000).max(beats.last().map_or(0, |b| b.time_ms));
            apply_with_duration(&beats, None, Edit::Downbeat { time_ms }, end)
        };
        if !next.iter().any(|b| b.beat_number == 1 && b.time_ms.abs_diff(time_ms) <= 1) {
            return Err(format!("Could not move the downbeat of {id}").into());
        }
        let mut files = vec![(dat.clone(), old_dat, parsed.with_beat_grid(&next))];
        if ext.exists() {
            let old = std::fs::read(&ext)?;
            let file = rbl_anlz::parse(&old)?;
            let edited = file.with_extended_grid_edit(&beats, &next, parsed.grid_offset().unwrap_or(0));
            let base = match &edited {
                Some(bytes) => rbl_anlz::parse(bytes)?,
                None => file,
            };
            // A chosen first bar pointed at the old beat 1: count from the start again.
            if let Some(bytes) = base.with_first_bar(0).or(edited) {
                files.push((ext, old, bytes));
            }
        }
        hash.update(item.to_string().as_bytes());
        for (_, old, new) in &files {
            hash.update(blake3::hash(old).as_bytes());
            hash.update(blake3::hash(new).as_bytes());
        }
        plan.push(json!({"track_id":id,"title":l.title.get(i),"artist":l.artist_name(i as u32),
            "first_downbeat_ms":{"from":beats[one].time_ms,"to":next.iter().find(|b| b.beat_number == 1).map(|b| b.time_ms)},
            "grid_slides_ms":if halves % 2 == 1 { time_ms.abs_diff(a.time_ms) } else { 0 }}));
        let bpm = l.bpm_x100[i];
        changes.push(Change { id, bpm, expected: bpm, relative, files });
    }
    let token = hash.finalize().to_hex().to_string();
    if q["commit"] != true {
        return Ok(json!({"plan":plan,"preview_token":token}));
    }
    if q["token"] != token {
        return Err("The preview no longer matches. Preview again.".into());
    }
    let folder = format!("downbeats/{}", &token[..12]);
    let (applied, failed) = save(db, dest, &folder, &changes)?;
    Ok(json!({"complete":failed.is_none(),"applied":applied,"failed":failed.map(|(id, error)| json!({"track_id":id,"error":error})),
        "plan":plan,"backup":dest.join(folder)}))
}
