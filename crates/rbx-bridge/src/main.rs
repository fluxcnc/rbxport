use rbl_db::{
    write::{TrackField, Writer},
    Library,
};
use serde_json::{json, Value};
use std::path::Path;
mod bulk;
mod cues;
mod delete;
mod downbeat;
mod metadata;
mod phrases;
mod playlists;
mod smart;
mod tags;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn main() -> Result<()> {
    let req: Value = serde_json::from_reader(std::io::stdin())?;
    let db = Library::open_installed_read_only()?;
    let dest = Path::new(req["dest"].as_str().unwrap_or(""));
    let answer = run(db, &req, dest)?;
    println!("{}", answer);
    Ok(())
}
fn run(db: Library, q: &Value, dest: &Path) -> Result<Value> {
    if matches!(
        q["op"].as_str(),
        Some(
            "cue_list"
                | "cue_create"
                | "cue_edit"
                | "cue_bulk_create"
                | "cue_bulk_edit"
                | "loop_bulk_create"
                | "loop_bulk_edit"
        )
    ) {
        return cues::handle(db, q, dest);
    }
    if matches!(q["op"].as_str(), Some("tag_bulk_assign" | "tag_bulk_edit")) {
        return bulk::handle(db, q, dest);
    }
    if q["op"].as_str().unwrap_or("").starts_with("tag_") {
        return tags::handle(db, q, dest);
    }
    if matches!(q["op"].as_str(), Some("playlist_delete" | "cue_delete")) {
        return delete::handle(db, q, dest);
    }
    if q["op"].as_str().unwrap_or("").starts_with("playlist_") {
        return playlists::handle(db, q, dest);
    }
    let (l, _) = rbl_index::load(&db)?;
    let info = |i: usize| json!({"id":l.ids[i].to_string(),"title":l.title.get(i),"artist":l.artist_name(i as u32),"album":l.album_name(i as u32),"genre":l.genre_name(i as u32),"label":l.label_name(i as u32),"comment":l.comment.get(i),"rating":l.rating[i],"bpm":l.bpm_x100[i] as f64/100.,"key":l.key_name(i as u32),"year":l.year[i],"color":usize::from(l.color[i]).checked_sub(1).and_then(|c| rbl_db::COLOR_NAMES.get(c)).unwrap_or(&"")});
    if q["op"] == "metadata_bulk" {
        return metadata::handle(db, q, dest, |id| l.row_of(id).map(|row| info(row as usize)));
    }
    if q["op"] == "phrase_cues" {
        return phrases::handle(db, &l, q, dest);
    }
    if matches!(q["op"].as_str(), Some("downbeat_grids" | "downbeat_shift")) {
        return downbeat::handle(db, &l, q, dest);
    }
    if q["op"] == "inspect_grid" {
        let id = q["id"].as_str().ok_or("Missing ID")?;
        let i = l.row_of(id).ok_or("No track")? as usize;
        let mut beats = vec![];
        let mut phrases = vec![];
        let path = l.analysis_path.get(i);
        if !path.is_empty() {
            let dat = rbl_anlz::resolve(&db.location().share_root, path)?;
            for ext in ["DAT", "EXT", "2EX"] {
                if let Ok(bytes) = std::fs::read(rbl_anlz::sibling(&dat, ext)) {
                    let file = rbl_anlz::parse(&bytes)?;
                    if let Some(grid) = file.beat_grid() {
                        beats = grid
                            .iter()
                            .map(|b| json!([b.beat_number, b.time_ms]))
                            .collect();
                    }
                    if let Some(parts) = file.phrases() {
                        phrases = parts.iter().map(|p| json!([p.beat, p.label])).collect();
                    }
                }
            }
        }
        return Ok(json!({"beats":beats,"phrases":phrases,"path":l.current_audio_path_of(id)}));
    }
    if q["op"] == "grid_scan" {
        // Read-only: summarize every stored beat grid.
        let mut rows = vec![];
        for i in 0..l.len() {
            let mut r = info(i);
            let path = l.analysis_path.get(i);
            r["locked"] = json!(l.analysis_locked(i));
            r["path"] = json!(l.folder_path.get(i));
            r["audio_present"] = json!(l.current_audio_path_of(&l.ids[i].to_string()).is_some());
            r["analysis_path"] = json!(path);
            if !path.is_empty() {
                let grid = rbl_anlz::resolve(&db.location().share_root, path)
                    .map_err(|e| e.to_string())
                    .and_then(|dat| {
                        r["dat"] = json!(dat);
                        std::fs::read(dat).map_err(|e| e.to_string())
                    })
                    .and_then(|b| rbl_anlz::parse(&b).map_err(|e| e.to_string()));
                match grid.map(|f| f.beat_grid()) {
                    Ok(Some(grid)) => {
                        let mut runs: Vec<(u32, u32)> = vec![];
                        for b in &grid {
                            let tempo = u32::from(b.tempo_x100);
                            match runs.last_mut() {
                                Some(last) if last.0 == tempo => last.1 += 1,
                                _ => runs.push((tempo, 1)),
                            }
                        }
                        r["beats"] = json!(grid.len());
                        r["runs"] = json!(runs);
                    }
                    Ok(None) => r["grid_error"] = json!("no grid"),
                    Err(e) => r["grid_error"] = json!(e),
                }
            }
            rows.push(r);
        }
        return Ok(json!({"tracks":rows}));
    }
    if q["op"] == "grid_constant" {
        // Maintenance only: replace grids with one constant tempo each, files and row together.
        let mut plans = vec![];
        for q in q["items"].as_array().ok_or("Missing items")? {
            let id = q["id"].as_str().ok_or("Missing ID")?;
            let i = l.row_of(id).ok_or("No track")? as usize;
            let bpm = u16::try_from(q["bpm_x100"].as_u64().ok_or("Missing BPM")?)?;
            let expected = u32::try_from(q["expected_x100"].as_u64().ok_or("Missing expected BPM")?)?;
            let anchor = q["anchor_ms"].as_f64().ok_or("Missing anchor")?;
            let number = q["first_number"].as_u64().ok_or("Missing beat number")?;
            if !(4_000..=49_900).contains(&bpm) || anchor < 0.0 || !(1..=4).contains(&number) {
                return Err("Invalid grid".into());
            }
            if l.analysis_locked(i) || l.bpm_x100[i] != expected {
                return Err(format!("Track {id} is locked or its BPM changed").into());
            }
            let relative = l.analysis_path.get(i).to_string();
            let dat = rbl_anlz::resolve(&db.location().share_root, &relative)?;
            let ext = rbl_anlz::sibling(&dat, "EXT");
            let old_dat = std::fs::read(&dat)?;
            let parsed = rbl_anlz::parse(&old_dat)?;
            if parsed.grid_offset().unwrap_or(0) != 0 {
                return Err(format!("Track {id} has a grid offset").into());
            }
            let period = 6_000_000.0 / f64::from(bpm);
            let end = f64::from(l.length_sec[i]) * 1000.0;
            let beats = rbl_anlz::encode::beat_grid_of(
                (0u32..)
                    .map(|n| (n, anchor + f64::from(n) * period))
                    .take_while(|(_, ms)| *ms <= end)
                    .map(|(n, ms)| (((number - 1 + u64::from(n)) % 4 + 1) as u16, bpm, ms.round() as u32)),
            );
            let mut files = vec![(dat.clone(), old_dat, parsed.with_beat_grid(&beats))];
            if ext.exists() {
                let old = std::fs::read(&ext)?;
                let file = rbl_anlz::parse(&old)?;
                let edited = file.with_extended_grid_edit(&parsed.beat_grid().unwrap_or_default(), &beats, 0);
                let base = match &edited {
                    Some(bytes) => rbl_anlz::parse(bytes)?,
                    None => file,
                };
                // A first bar is a beat index, so it does not carry over to a new grid.
                if let Some(bytes) = base.with_first_bar(0).or(edited) {
                    files.push((ext, old, bytes));
                }
            }
            plans.push(downbeat::Change { id, bpm: u32::from(bpm), expected, relative, files });
        }
        let (applied, failed) = downbeat::save(db, dest, "grid-before-constant", &plans)?;
        return Ok(json!({"complete":failed.is_none(),"applied":applied,"failed":failed}));
    }
    if q["op"] == "catalog_read" {
        let mut lists = std::collections::HashMap::<String, Vec<String>>::new();
        let mut tags = std::collections::HashMap::<String, Vec<String>>::new();
        for (sql,map) in [
            ("SELECT s.ContentID,p.Name FROM djmdSongPlaylist s JOIN djmdPlaylist p ON p.ID=s.PlaylistID WHERE p.rb_local_deleted=0 AND s.rb_local_deleted=0",&mut lists),
            ("SELECT ContentID,MyTagID FROM djmdSongMyTag WHERE rb_local_deleted=0",&mut tags)]{
            let mut stmt=db.connection().prepare(sql)?;
            for pair in stmt.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?{
                let (id,name)=pair?;
                map.entry(id).or_default().push(name);
            }
        }

        let mut rows = Vec::new();
        for i in 0..l.len() {
            let mut r = info(i);
            r["playlists"] = json!(lists.remove(&l.ids[i].to_string()).unwrap_or_default());
            r["tags"] = json!(tags.remove(&l.ids[i].to_string()).unwrap_or_default());
            if q["check_grids"]
                .as_array()
                .is_some_and(|ids| ids.contains(&r["id"]))
            {
                let dat = rbl_anlz::resolve(&db.location().share_root, l.analysis_path.get(i))?;
                let grid = rbl_anlz::parse(&std::fs::read(dat)?)?
                    .beat_grid()
                    .ok_or("Missing beat grid")?;
                r["tempo_values"] = json!(grid
                    .iter()
                    .map(|b| b.tempo_x100)
                    .collect::<std::collections::BTreeSet<_>>());
            }
            r["path"] = json!(l.folder_path.get(i));
            r["seconds"] = json!(l.length_sec[i]);
            rows.push(r);
        }
        return Ok(json!({"tracks":rows}));
    }

    if q["op"] == "find" {
        let term = q["query"].as_str().unwrap_or("").to_lowercase();
        let rows: Vec<_> = (0..l.len())
            .filter(|&i| {
                l.ids[i].to_string() == term
                    || [
                        l.title.get(i),
                        l.artist_name(i as u32),
                        l.album_name(i as u32),
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&term))
            })
            .take(q["limit"].as_u64().unwrap_or(20) as usize)
            .map(info)
            .collect();
        return Ok(json!({"tracks":rows}));
    }
    if q["op"] == "edit" {
        let id = q["id"].as_str().ok_or("missing id")?;
        let i = l.row_of(id).ok_or("unknown track")? as usize;
        let field = q["field"].as_str().ok_or("missing field")?;
        let value = q["value"].as_str().ok_or("missing value")?;
        let before = info(i);
        if q["commit"] != true {
            return Ok(json!({"before":before,"field":field,"proposed":value}));
        }
        if before[field] != q["expected"] {
            return Err("Stored value changed. Preview again.".into());
        }
        let loc = db.location().clone();
        drop(db);
        let mut writer = Writer::open(loc, dest)?;
        match field {
            "rating" => writer.set_rating(id, value.parse()?)?,
            "comment" => writer.set_comment(id, value)?,
            _ => writer.set_field(
                id,
                TrackField::parse(field).ok_or("unsupported field")?,
                value,
            )?,
        };
        return Ok(
            json!({"edited":id,"field":field,"previous":before[field],"requested":value,"backup_directory":dest}),
        );
    }
    if q["op"] != "export" {
        return Err("unknown action".into());
    }
    let volume = rbl_core::durable::VolumeIdentity::capture(dest)?;
    if db.location().is_real_install {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW};
        let root: Vec<_> = dest
            .to_str()
            .ok_or("bad path")?
            .encode_utf16()
            .chain([0])
            .collect();
        let mut serial = 0;
        // Both APIs read a nul-terminated drive root. Only the serial output is requested.
        let ok = unsafe {
            GetDriveTypeW(root.as_ptr()) == 2
                && GetVolumeInformationW(
                    root.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut serial,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                ) != 0
        };
        if !ok || q["serial"] != format!("{serial:08X}") {
            return Err("Target volume changed".into());
        }
    }
    if let Some(m) = rbl_export::Manifest::load(dest) {
        if m.playlists
            .iter()
            .any(|p| !p.device_only && p.library_id == 0)
        {
            return Err("Existing export has unlinked playlists at risk of replacement. Use rbxport to reconcile first.".into());
        }
    }
    let ids: Vec<String> = serde_json::from_value(q["ids"].clone())?;
    let mut extras = rbl_db::export_info::track_extras(db.connection(), &ids)?;
    let mut tracks = vec![];
    let mut bytes = 0u64;
    for id in q["ids"].as_array().ok_or("missing ids")? {
        let id = id.as_str().ok_or("invalid id")?;
        let row = l.row_of(id).ok_or_else(|| format!("unknown track {id}"))?;
        let i = row as usize;
        let path = l
            .current_audio_path_of(id)
            .ok_or_else(|| format!("audio missing for {id}"))?;
        bytes += path.metadata()?.len();
        let anlz = l.analysis_path.get(i);
        let analysis_source = if anlz.is_empty() {
            None
        } else {
            Some(rbl_anlz::resolve(&db.location().share_root, anlz)?)
        };
        let extra = extras.remove(id).ok_or("missing track metadata")?;
        tracks.push(rbl_export::SourceTrack {
            metadata: extra.metadata,
            master_origin: extra.master_origin,
            cues: Some(extra.cues),
            id: l.ids[i],
            source_path: path,
            analysis_source,
            year: l.year[i],
            bitrate: l.bitrate[i],
            sample_rate: l.sample_rate[i],
            file_size: l.file_size[i],
            title: l.title.get(i).into(),
            artist: l.artist_name(row).into(),
            album: l.album_name(row).into(),
            genre: l.genre_name(row).into(),
            label: l.label_name(row).into(),
            key: l.key_name(row).into(),
            comment: l.comment.get(i).into(),
            date_added: l.date_added.get(i).into(),
            release_date: l.release_date.get(i).into(),
            bpm_x100: l.bpm_x100[i],
            duration_sec: l.length_sec[i].try_into()?,
            rating: l.rating[i],
            color_id: l.color[i],
            ..Default::default()
        });
    }
    let name = q["name"].as_str().ok_or("missing playlist name")?;
    if q["commit"] != true {
        return Ok(
            json!({"playlist":name,"audio_bytes":bytes,"tracks":tracks.len(),"destination":dest}),
        );
    }
    let playlist = rbl_export::SourcePlaylist {
        device_only: true,
        name: name.into(),
        track_indices: (0..tracks.len()).collect(),
        ..Default::default()
    };
    let sync = rbl_export::SyncSource {
        db_id: rbl_db::export_info::db_id(db.connection())?,
        ..Default::default()
    };
    let options = rbl_export::ExportOptions {
        sync: Some(&sync),
        keep_unlisted: true,
        expected_volume: Some(&volume),
        ..Default::default()
    };
    let r =
        rbl_export::export_with_options(dest, &tracks, &[playlist], &[], &options, &mut |_| {})?;
    Ok(
        json!({"playlist":name,"tracks":r.tracks,"bytes_copied":r.bytes_copied,"analysis_files":r.analysis_files,"skipped":r.skipped,"failed":r.failed,"verified":r.verified,"kept":r.kept_existing,"warnings":format!("{:?}",r.warnings),"destination":dest}),
    )
}

#[test]
fn fixture_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    let loc = fixture::build(dir, Default::default())?;
    let open = || Library::open(loc.clone(), OpenMode::ReadOnly);
    let usb = dir.join("usb");
    std::fs::create_dir(&usb)?;
    for n in 0..2 {
        let audio = dir.join(format!("sample{n}.wav"));
        let mut data = b"RIFF".to_vec();
        data.extend(176436u32.to_le_bytes());
        data.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data");
        data.extend(176400u32.to_le_bytes());
        data.resize(176444, 0);
        std::fs::write(&audio, data)?;
        fixture::point_at_audio(&loc, n, audio.to_str().unwrap(), 1)?;
        let id = fixture::track_id(n);
        let edit = json!({"op":"edit","id":id,"field":"title","expected":format!("sample{n}"),"value":format!("Test {n}"),"commit":true});
        run(open()?, &edit, &dir.join("backup"))?;
        assert!(run(open()?, &edit, &dir.join("backup")).is_err());
        if n == 0 {
            let relative = "/PIONEER/USBANLZ/P001/00000001/ANLZ0000.DAT";
            let dat = rbl_anlz::resolve(&loc.share_root, relative)?;
            std::fs::create_dir_all(dat.parent().unwrap())?;
            for ext in ["DAT", "EXT"] {
                let mut b = rbl_anlz::AnlzBuilder::new();
                b.path("/sample0.wav").cue_lists(ext == "EXT");
                std::fs::write(rbl_anlz::sibling(&dat, ext), b.finish())?;
            }
            fixture::set_analysis_path(&loc, n, relative)?;
            let call = |q: Value| run(open()?, &q, &dir.join("backup"));
            let apply = |mut q: Value| -> Result<Value> {
                q["token"] = call(q.clone())?["preview_token"].clone();
                q["commit"] = json!(true);
                let r = call(q)?;
                assert_eq!(r["complete"], true, "{r}");
                Ok(r["cue_id"].clone())
            };
            let memory = apply(
                json!({"op":"cue_create","track_id":id,"position_ms":100,"comment":"Intro","color":3}),
            )?;
            let hot = json!({"op":"cue_create","track_id":id,"position_ms":400,"pad":"A"});
            let a = apply(hot.clone())?;
            assert!(call(hot).is_err());
            let mut edit = json!({"op":"cue_edit","track_id":id,"cue_id":a,"position_ms":600,"comment":"Drop","pad":"D","color":21});
            let stale = call(edit.clone())?["preview_token"].clone();
            apply(json!({"op":"cue_create","track_id":id,"position_ms":800,"pad":"D"}))?;
            edit["token"] = stale;
            edit["commit"] = json!(true);
            assert!(call(edit.clone()).is_err());
            edit["commit"] = json!(false);
            assert_eq!(
                call(edit.clone())?["plan"]["other_pad_changes"][0]["to"],
                "C"
            );
            apply(edit)?;
            apply(
                json!({"op":"cue_edit","track_id":id,"cue_id":memory,"position_ms":200,"color":-1,"comment":"Start"}),
            )?;
            let list = call(json!({"op":"cue_list","track_id":id}))?;
            assert_eq!(list["cues"][0]["color"], Value::Null);
            assert_eq!(list["cues"][1]["pad"], "D");
            assert_eq!(list["cues"][2]["pad"], "C");
            assert!(call(json!({"op":"cue_create","track_id":id,"position_ms":2000})).is_err());
            let loop_result = call(
                json!({"op":"loop_bulk_create","items":[{"track_id":id,"position_ms":300,"end_ms":500,"pad":"F"}]}),
            )?;
            let written = call(
                json!({"op":"loop_bulk_create","items":[{"track_id":id,"position_ms":300,"end_ms":500,"pad":"F"}],"commit":true,"token":loop_result["preview_token"]}),
            )?;
            assert_eq!(written["applied"], 1);
            fixture::set_tempo(&loc, n, 12000)?;
            let before = std::fs::read(&dat)?;
            let grid = |expected: u32| json!({"op":"grid_constant","items":[{"id":id,"bpm_x100":24000,"expected_x100":expected,"anchor_ms":100.0,"first_number":3}]});
            assert!(call(grid(11900)).is_err());
            {
                let w = Library::open(loc.clone(), OpenMode::ReadWrite)?;
                w.connection().execute_batch("CREATE TRIGGER fail_grid BEFORE UPDATE OF BPM ON djmdContent BEGIN SELECT RAISE(ABORT,'fixture stop'); END;")?;
            }
            assert_eq!(call(grid(12000))?["complete"], false);
            assert_eq!(std::fs::read(&dat)?, before);
            {
                let w = Library::open(loc.clone(), OpenMode::ReadWrite)?;
                w.connection().execute_batch("DROP TRIGGER fail_grid;")?;
            }
            assert_eq!(call(grid(12000))?["complete"], true);
            let beats = rbl_anlz::parse(&std::fs::read(&dat)?)?.beat_grid().unwrap_or_default();
            assert_eq!(beats.iter().map(|b| (b.beat_number, b.tempo_x100, b.time_ms)).collect::<Vec<_>>(),
                vec![(3, 24000, 100), (4, 24000, 350), (1, 24000, 600), (2, 24000, 850)]);
            let shift = |by: f64| json!({"op":"downbeat_shift","items":[{"track_id":id,"move_beats":by}]});
            let numbers = || -> Result<Vec<_>> {
                let beats = rbl_anlz::parse(&std::fs::read(&dat)?)?.beat_grid().unwrap_or_default();
                Ok(beats.iter().map(|b| (b.beat_number, b.time_ms)).collect())
            };
            assert!(call(shift(4.0)).is_err());
            assert!(call(shift(0.3)).is_err());
            let mut stale = shift(1.0);
            stale["token"] = json!("wrong");
            stale["commit"] = json!(true);
            assert!(call(stale).is_err());
            let commit = |by: f64| -> Result<Value> {
                let mut q = shift(by);
                q["token"] = call(q.clone())?["preview_token"].clone();
                q["commit"] = json!(true);
                call(q)
            };
            assert_eq!(commit(1.0)?["complete"], true);
            assert_eq!(numbers()?, vec![(2, 100), (3, 350), (4, 600), (1, 850)]);
            // A beat past the whole-second track length survives a renumbering.
            let late = rbl_anlz::encode::beat_grid_of((0..5u32).map(|b| ((b % 4 + 1) as u16, 24000, 100 + b * 250)));
            let saved = std::fs::read(&dat)?;
            std::fs::write(&dat, rbl_anlz::parse(&saved)?.with_beat_grid(&late))?;
            assert_eq!(commit(2.0)?["complete"], true);
            assert_eq!(numbers()?, vec![(3, 100), (4, 350), (1, 600), (2, 850), (3, 1100)]);
            assert_eq!(commit(1.5)?["complete"], true);
            assert!(numbers()?.contains(&(1, 975)), "{:?}", numbers()?);
            std::fs::write(&dat, saved)?;
            fixture::set_tempo(&loc, n, 24000)?;
            let listed = call(json!({"op":"downbeat_grids","ids":[id]}))?;
            assert_eq!(listed["tracks"][0]["beats"][3], json!([1, 850]));
        }
        let result = run(
            open()?,
            &json!({"op":"export","ids":[id],"name":format!("List {n}"),"commit":true}),
            &usb,
        )?;
        println!("{result}");
        assert_eq!(result["failed"], json!([]));
        assert_eq!(result["skipped"], json!([]));
        assert!(usb.join("PIONEER/rekordbox/export.pdb").is_file());
        assert!(usb.join("PIONEER/rekordbox/exportLibrary.db").is_file());
    }
    fn find_ext(path: &Path) -> Result<Vec<std::path::PathBuf>> {
        let mut found = vec![];
        for entry in std::fs::read_dir(path)? {
            let path = entry?.path();
            if path.is_dir() {
                found.extend(find_ext(&path)?);
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("EXT"))
            {
                found.push(path)
            }
        }
        Ok(found)
    }
    let mut exported = vec![];
    for file in find_ext(&usb.join("PIONEER/USBANLZ"))? {
        exported.extend(rbl_anlz::parse(&std::fs::read(file)?)?.cue_entries());
    }
    assert!(
        exported
            .iter()
            .any(|c| c.hot_cue == 0 && c.time_ms == 200 && c.comment.as_deref() == Some("Start")),
        "{exported:?}"
    );
    assert!(exported
        .iter()
        .any(|c| c.hot_cue == 4 && c.time_ms == 600 && c.comment.as_deref() == Some("Drop")));
    assert!(exported
        .iter()
        .any(|c| c.hot_cue == 6 && c.time_ms == 300 && c.loop_time_ms == 500));
    let check = rbl_export::verify(&usb)?;
    assert_eq!(
        (check.tracks, check.playlists, check.audio_present),
        (2, 2, 2)
    );
    assert!(std::fs::read_dir(dir.join("backup"))?.next().is_some());
    Ok(())
}
