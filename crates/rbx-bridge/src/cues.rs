use super::{json, Library, Path, Result, Value, Writer};
const PADS: [i64; 16] = [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17];
fn letter(i: usize) -> String {
    char::from(b'A' + i as u8).to_string()
}
fn slot(k: i64) -> Option<usize> {
    PADS.iter().position(|&n| n == k)
}

pub fn read(db: &Library, track: &str) -> Result<Value> {
    let conn = db.connection();
    let (title,duration,bpm):(String,i64,i64)=conn.query_row("SELECT COALESCE(Title,''),COALESCE(Length,0),COALESCE(BPM,0) FROM djmdContent WHERE ID=?1 AND rb_local_deleted=0",[track],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|_|"Track not found")?;
    let cues = {
        let mut stmt=conn.prepare("SELECT ID,COALESCE(Kind,-1),InMsec,OutMsec,Color,ColorTableIndex,COALESCE(Comment,''),COALESCE(BeatLoopSize,0) FROM djmdCue WHERE ContentID=?1 AND rb_local_deleted=0 ORDER BY InMsec,Kind,ID")?;
        let rows=stmt.query_map([track],|r|{
 let k:i64=r.get(1)?;
 let pad=slot(k);
 let color=r.get::<_,Option<i64>>(if pad.is_some(){5}else{4})?.filter(|v|if pad.is_some(){(1..=64).contains(v)}else{(0..=7).contains(v)});
 Ok(json!({"cue_id":r.get::<_,String>(0)?,"kind":k,"active":k==4,"beat_size":r.get::<_,i64>(7)?,"pad":pad.map(letter),"position_ms":r.get::<_,Option<i64>>(2)?,"out_ms":r.get::<_,Option<i64>>(3)?,"color":color,"comment":r.get::<_,String>(6)?}))
 })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let state = json!({"track_id":track,"title":title,"duration_seconds":duration,"bpm_x100":bpm,"cues":cues});

    Ok(state)
}
fn plan_one(state: &Value, q: &Value) -> Result<Value> {
    let track = &state["track_id"];
    let title = &state["title"];
    let duration = state["duration_seconds"].as_i64().unwrap_or_default();
    let cues = state["cues"].as_array().ok_or("Missing cues")?;
    let create = q["op"] == "cue_create";
    let id = q["cue_id"].as_str().unwrap_or("").to_string();
    let before = if create {
        Value::Null
    } else {
        cues.iter()
            .find(|c| c["cue_id"] == id)
            .ok_or("Cue not found on this track")?
            .clone()
    };
    let old_kind = before["kind"].as_i64().unwrap_or(0);
    if !matches!(old_kind, 0..=17) {
        return Err("Unsupported cue type".into());
    }
    let from = slot(old_kind);
    let to = if let Some(p) = q["pad"].as_str() {
        if !create && from.is_none() {
            return Err("Only hot cues can move to a pad".into());
        }
        Some(
            (0..16)
                .find(|&n| letter(n) == p)
                .ok_or("Use hot cue A through P")?,
        )
    } else {
        from
    };
    let mut shifts = vec![];
    if to != from {
        let mut occupied = std::collections::HashSet::new();
        for c in cues {
            let Some(n) = c["kind"].as_i64().and_then(slot) else {
                continue;
            };
            if !occupied.insert(n) {
                return Err("Resolve duplicate pads in rbxport first".into());
            }
            if create && to == Some(n) {
                return Err("Pad already occupied. Use cue_edit.".into());
            }
            if let (Some(a), Some(b)) = (from, to) {
                let moved = if a < n && n <= b {
                    n - 1
                } else if b <= n && n < a {
                    n + 1
                } else {
                    continue;
                };
                shifts.push(json!({"cue_id":c["cue_id"],"from":letter(n),"to":letter(moved)}));
            }
        }
    }
    let pos = q["position_ms"].as_u64().map(u32::try_from).transpose()?;
    if !q["position_ms"].is_null() && pos.is_none() {
        return Err("Invalid position".into());
    }
    if create && pos.is_none() {
        return Err("Position required".into());
    }
    let looping = q["loop"] == true;
    if looping
        && !create
        && !before["out_ms"]
            .as_i64()
            .is_some_and(|end| end > before["position_ms"].as_i64().unwrap_or(0))
    {
        return Err("Select an existing loop ID, not a cue point".into());
    }
    if let Some(ms) = pos {
        if duration > 0 && i64::from(ms) >= duration * 1000 {
            return Err("Position outside recorded track duration".into());
        }
        if !looping && (old_kind == 4 || before["out_ms"].as_i64().is_some_and(|end| end > 0)) {
            return Err("Use loop_bulk_edit for loop timing".into());
        }
        if to.is_none()
            && cues
                .iter()
                .any(|c| c["cue_id"] != id && c["pad"].is_null() && c["position_ms"] == ms)
        {
            return Err("Memory cue already at this position".into());
        }
    }
    let comment = q["comment"].as_str();
    if comment.is_some_and(|s| s.contains('\0') || s.encode_utf16().count() > 255) {
        return Err("Invalid cue comment".into());
    }
    let color = q["color"].as_i64();
    if color.is_some_and(|n| n != -1 && !(if to.is_some() { 1..=64 } else { 0..=7 }).contains(&n)) {
        return Err("Invalid palette index".into());
    }
    let mut after = if create {
        json!({"position_ms":pos,"comment":"","color":null,"pad":to.map(letter),"kind":to.map_or(0,|n|PADS[n]),"out_ms":null})
    } else {
        before.clone()
    };
    if let Some(ms) = pos {
        after["position_ms"] = json!(ms)
    }
    if let Some(n) = to {
        after["pad"] = json!(letter(n));
        after["kind"] = json!(PADS[n]);
    }
    if let Some(text) = comment {
        after["comment"] = json!(text)
    }
    if let Some(n) = color {
        after["color"] = json!(u8::try_from(n).ok())
    }

    let mut deactivated = vec![];
    if looping {
        let start = after["position_ms"].as_u64().ok_or("Missing loop start")?;
        let (end, size) = if let Some(beats) = q["beats"].as_f64() {
            if !q["end_ms"].is_null() {
                return Err("Specify end_ms or beats, not both".into());
            }
            let bpm = state["bpm_x100"]
                .as_u64()
                .filter(|v| *v > 0)
                .ok_or("Track has no BPM. Supply end_ms")?;
            let mut n = (beats * 32.) as u64;
            let mut d = 32u64;
            if n == 0 || n > 65535 * 32 || n as f64 != beats * 32. {
                return Err("Use a positive beat count in multiples of 1/32".into());
            }
            while d > 1 && n % 2 == 0 {
                n /= 2;
                d /= 2;
            }
            if n > 65535 {
                return Err("Beat count too large".into());
            }
            (
                start + (6000000. * beats / bpm as f64).round() as u64,
                (n << 16) | d,
            )
        } else if let Some(end) = q["end_ms"].as_u64() {
            (end, 0)
        } else {
            if create || !q["end_ms"].is_null() {
                return Err("Supply an end_ms or beats".into());
            }
            let prev = before["position_ms"].as_u64().ok_or("Invalid loop start")?;
            let length = before["out_ms"]
                .as_u64()
                .and_then(|v| v.checked_sub(prev))
                .ok_or("Invalid loop duration")?;
            (start + length, before["beat_size"].as_u64().unwrap_or(0))
        };
        if end <= start || end > u32::MAX as u64 || (duration > 0 && end > duration as u64 * 1000) {
            return Err("Loop must end after its start and within the track".into());
        }
        after["out_ms"] = json!(end);
        after["beat_size"] = json!(size);
        let active = q["active"].as_bool().unwrap_or(old_kind == 4);
        if active && to.is_some() {
            return Err("Only memory loops can be active".into());
        }
        after["active"] = json!(active);
        if to.is_none() {
            after["kind"] = json!(if active { 4 } else { 0 });
        }
        if active && old_kind != 4 {
            for c in cues.iter().filter(|c| c["kind"] == 4) {
                deactivated.push(c["cue_id"].clone());
            }
        }
    }
    Ok(
        json!({"track_id":track,"title":title,"before":before,"after":after,"other_pad_changes":shifts,"deactivated_loop_ids":deactivated,"loop":looping}),
    )
}
fn apply(w: &mut Writer, plan: &Value, dest: &Path) -> Result<Value> {
    let track = plan["track_id"].as_str().ok_or("Missing track")?;
    let before = &plan["before"];
    let after = &plan["after"];
    let create = before.is_null();
    let mut id = before["cue_id"].as_str().unwrap_or("").to_string();
    let from = before["kind"].as_i64().and_then(slot);
    let to = after["kind"].as_i64().and_then(slot);
    let pos = after["position_ms"]
        .as_u64()
        .filter(|_| before["position_ms"] != after["position_ms"])
        .map(u32::try_from)
        .transpose()?;
    let comment = after["comment"].as_str().filter(|s| {
        if create {
            !s.is_empty()
        } else {
            before["comment"] != after["comment"]
        }
    });
    let color = (before["color"] != after["color"]).then(|| after["color"].as_i64().unwrap_or(-1));
    let mut saved = vec![];
    let result = (|| -> Result<()> {
        let looping = plan["loop"] == true;
        if looping
            && (create
                || pos.is_some()
                || before["out_ms"] != after["out_ms"]
                || before["beat_size"] != after["beat_size"])
        {
            id = w.mcp_loop_timing(
                track,
                if create { None } else { Some(id.as_str()) },
                to.map_or(0, |n| PADS[n] as u8),
                after["position_ms"]
                    .as_u64()
                    .ok_or("Missing start")?
                    .try_into()?,
                after["out_ms"].as_u64().ok_or("Missing end")?.try_into()?,
                after["beat_size"]
                    .as_u64()
                    .ok_or("Missing size")?
                    .try_into()?,
            )?;
            saved.push(if create { "created" } else { "timing" });
        }
        if create && !looping {
            id = w.add_cue(
                track,
                to.map_or(0, |n| PADS[n] as u8),
                pos.ok_or("Missing position")?,
            )?;
            saved.push("created");
        } else if !create {
            if w.cue_owner(&id)?.as_deref() != Some(track) {
                return Err("Cue owner changed".into());
            }
            if from != to {
                w.move_hot_cue(&id, PADS[to.ok_or("Missing pad")?] as u8)?;
                saved.push("pad");
            }
            if let Some(ms) = pos.filter(|_| !looping) {
                w.move_cue(&id, ms)?;
                saved.push("position_ms");
            }
        }
        if looping && (after["active"] == true) != (before["active"] == true) {
            w.set_active_loop(&id, after["active"] == true)?;
            saved.push("active");
        }
        if let Some(text) = comment {
            w.set_cue_comment(&id, text)?;
            saved.push("comment");
        }
        if let Some(n) = color {
            w.set_cue_colour(&id, u8::try_from(n).ok())?;
            saved.push("color");
        }
        Ok(())
    })();
    Ok(
        json!({"complete":result.is_ok(),"error":result.err().map(|e|e.to_string()),"saved":saved,"cue_id":id,"track_id":track,"backup_directory":dest}),
    )
}

fn simulate(state: &mut Value, plan: &Value, index: usize) -> Result<()> {
    let cues = state["cues"].as_array_mut().ok_or("Missing cues")?;
    for shift in plan["other_pad_changes"]
        .as_array()
        .ok_or("Missing pad changes")?
    {
        let cue = cues
            .iter_mut()
            .find(|c| c["cue_id"] == shift["cue_id"])
            .ok_or("Missing shifted cue")?;
        let pad = (0..16)
            .find(|&n| shift["to"] == letter(n))
            .ok_or("Invalid shifted pad")?;
        cue["pad"] = shift["to"].clone();
        cue["kind"] = json!(PADS[pad]);
    }
    for c in cues.iter_mut().filter(|c| {
        plan["deactivated_loop_ids"]
            .as_array()
            .is_some_and(|ids| ids.contains(&c["cue_id"]))
    }) {
        c["kind"] = json!(0);
        c["active"] = json!(false);
    }
    let mut after = plan["after"].clone();
    if plan["before"].is_null() {
        after["cue_id"] = json!(format!("new-{index}"));
        cues.push(after);
    } else {
        let cue = cues
            .iter_mut()
            .find(|c| c["cue_id"] == after["cue_id"])
            .ok_or("Missing edited cue")?;
        *cue = after;
    }
    Ok(())
}

pub fn handle(db: Library, q: &Value, dest: &Path) -> Result<Value> {
    use std::collections::{BTreeMap, HashSet};
    let op = q["op"].as_str().ok_or("Missing operation")?;
    if op == "cue_list" {
        return read(&db, q["track_id"].as_str().ok_or("Missing track")?);
    }
    let bulk = op.contains("_bulk_");
    let items = if bulk {
        q["items"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or("Empty cue batch")?
            .as_slice()
    } else {
        std::slice::from_ref(q)
    };
    let mut states = BTreeMap::new();
    let mut initial = vec![];
    let mut plans = vec![];
    let mut targets = HashSet::new();
    for (i, item) in items.iter().enumerate() {
        let track = item["track_id"].as_str().ok_or("Missing track ID")?;
        if !states.contains_key(track) {
            let state = read(&db, track).map_err(|e| format!("Track {track}: {e}"))?;
            initial.push(state.clone());
            states.insert(track, state);
        }
        let state = states.get_mut(track).ok_or("Missing track")?;
        let mut request = item.clone();
        request["loop"] = json!(op.starts_with("loop_"));
        request["op"] = json!(if op.ends_with("create") {
            "cue_create"
        } else {
            "cue_edit"
        });
        if request["op"] == "cue_edit" {
            let id = item["cue_id"].as_str().ok_or("Missing cue ID")?;
            if !targets.insert((track, id)) {
                return Err(format!("Combine all changes for cue {id} into one edit").into());
            }
        }
        let mut plan = plan_one(state, &request)
            .map_err(|e| format!("Item {} on track {track}: {e}", i + 1))?;
        if plan["before"] == plan["after"] {
            continue;
        }
        if bulk {
            plan["item_number"] = json!(i + 1);
            simulate(state, &plan, i)?;
        }
        plans.push(plan);
    }
    if !bulk && plans.is_empty() {
        return Err("No cue changes requested".into());
    }
    let token = blake3::hash(&serde_json::to_vec(&(
        op,
        &initial,
        &plans,
        &q["items"],
        &db.location().master_db,
    ))?)
    .to_hex()
    .to_string();
    let unchanged = items.len() - plans.len();
    if q["commit"] != true {
        if !bulk {
            return Ok(json!({"plan":plans[0],"preview_token":token}));
        }
        let offset = q["offset"].as_u64().unwrap_or(0) as usize;
        let page: Vec<_> = plans.iter().skip(offset).take(100).collect();
        return Ok(
            json!({"changes":plans.len(),"tracks":states.len(),"unchanged":unchanged,"offset":offset,"more":offset.saturating_add(page.len())<plans.len(),"plan":page,"preview_token":token,"commit_scope":"all pages"}),
        );
    }
    if q["token"] != token {
        return Err("Cue state or request changed. Preview again.".into());
    }
    let loc = db.location().clone();
    drop(db);
    let mut completed = vec![];
    if !plans.is_empty() {
        let mut w = Writer::open(loc, dest)?;
        for plan in &plans {
            let mut result = apply(&mut w, plan, dest)?;
            if !bulk {
                return Ok(result);
            }
            result["item_number"] = plan["item_number"].clone();
            if result["complete"] != true {
                return Ok(
                    json!({"complete":false,"failed":result,"remaining":plans.len()-completed.len()-1,"completed":completed,"unchanged":unchanged,"backup_directory":dest}),
                );
            }
            completed.push(json!({"item_number":plan["item_number"],"track_id":result["track_id"],"cue_id":result["cue_id"]}));
        }
    }
    Ok(
        json!({"complete":true,"applied":completed.len(),"completed":completed,"unchanged":unchanged,"backup_directory":dest}),
    )
}

#[test]
fn batch_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(tmp.path(), Default::default())?;
    let call = |q: Value| {
        handle(
            Library::open(loc.clone(), OpenMode::ReadOnly)?,
            &q,
            &tmp.path().join("backup"),
        )
    };
    let apply = |mut q: Value| {
        q["token"] = call(q.clone())?["preview_token"].clone();
        q["commit"] = json!(true);
        call(q)
    };
    let mut items = vec![];
    for i in 0..35 {
        let id = fixture::track_id(i);
        items.push(json!({"track_id":id,"position_ms":50,"comment":"Intro","color":0}));
        items.push(json!({"track_id":id,"position_ms":100,"pad":"A","color":1}));
        items.push(json!({"track_id":id,"position_ms":200,"pad":"D","color":64}));
    }
    let mut batch = json!({"op":"cue_bulk_create","items":items});
    let first = call(batch.clone())?;
    assert_eq!(first["plan"].as_array().unwrap().len(), 100);
    batch["offset"] = json!(100);
    let last = call(batch.clone())?;
    assert_eq!(last["plan"].as_array().unwrap().len(), 5);
    assert_eq!(first["preview_token"], last["preview_token"]);
    for i in [0, 1] {
        let mut bad = batch.clone();
        bad["items"].as_array_mut().unwrap().push(items[i].clone());
        assert!(call(bad).is_err());
    }
    let made = apply(batch.clone())?;
    assert_eq!(made["applied"], 105);
    assert!(call(batch).is_err());
    let ids = &made["completed"];
    let mut edits = json!({"op":"cue_bulk_edit","items":[
 {"track_id":"10000","cue_id":ids[1]["cue_id"],"pad":"D","position_ms":300},
 {"track_id":"10000","cue_id":ids[2]["cue_id"],"comment":"Verse","color":-1},
 {"track_id":"10001","cue_id":ids[3]["cue_id"],"position_ms":35,"comment":"Start"},
 {"track_id":"10002","cue_id":ids[6]["cue_id"],"position_ms":50}]});
    let preview = call(edits.clone())?;
    assert_eq!(preview["unchanged"], 1);
    assert_eq!(preview["plan"][1]["before"]["pad"], "C");
    assert_eq!(apply(edits.clone())?["applied"], 3);
    edits["token"] = preview["preview_token"].clone();
    edits["commit"] = json!(true);
    assert!(call(edits).is_err());
    let read = |track: &str| call(json!({"op":"cue_list","track_id":track}));
    let result = read("10000")?;
    assert_eq!(result["cues"][1]["comment"], "Verse");
    assert_eq!(result["cues"][1]["pad"], "C");
    assert_eq!(result["cues"][1]["color"], Value::Null);
    assert_eq!(result["cues"][2]["pad"], "D");
    assert_eq!(read("10001")?["cues"][0]["position_ms"], 35);
    Library::open(loc.clone(),OpenMode::ReadWrite)?.connection().execute_batch(
 "CREATE TRIGGER fail_comment BEFORE UPDATE OF Comment ON djmdCue WHEN NEW.ContentID='10001' BEGIN SELECT RAISE(ABORT,'fixture stop'); END;")?;
    let failed = apply(json!({"op":"cue_bulk_create","items":[
 {"track_id":"10000","position_ms":500},{"track_id":"10001","position_ms":500,"comment":"Drop"},{"track_id":"10002","position_ms":500}]}))?;
    assert_eq!(failed["complete"], false);
    assert_eq!(failed["failed"]["saved"], json!(["created"]));
    assert_eq!(failed["remaining"], 1);
    assert_eq!(read("10002")?["cues"].as_array().unwrap().len(), 3);
    Ok(())
}
#[test]
fn loop_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(tmp.path(), Default::default())?;
    for i in 0..2 {
        fixture::set_tempo(&loc, i, 12000)?;
    }
    let call = |q: Value| {
        handle(
            Library::open(loc.clone(), OpenMode::ReadOnly)?,
            &q,
            &tmp.path().join("backup"),
        )
    };
    let apply = |mut q: Value| {
        q["token"] = call(q.clone())?["preview_token"].clone();
        q["commit"] = json!(true);
        call(q)
    };
    let read = || call(json!({"op":"cue_list","track_id":"10000"}));
    let create = json!({"op":"loop_bulk_create","items":[
 {"track_id":"10000","position_ms":100,"beats":4,"active":true},
 {"track_id":"10000","position_ms":3000,"end_ms":4000},
 {"track_id":"10001","position_ms":200,"pad":"A","beats":0.5,"color":5},
 {"track_id":"10001","position_ms":600,"pad":"B","end_ms":800}]});
    let made = apply(create.clone())?;
    assert_eq!(made["applied"], 4, "{made}");
    assert!(call(create).is_err());
    let ids = &made["completed"];
    assert_eq!(read()?["cues"][0]["out_ms"], 2100);
    let edit = json!({"op":"loop_bulk_edit","items":[
 {"track_id":"10000","cue_id":ids[0]["cue_id"],"position_ms":200},
 {"track_id":"10000","cue_id":ids[1]["cue_id"],"active":true,"beats":2.5},
 {"track_id":"10001","cue_id":ids[2]["cue_id"],"pad":"B","end_ms":500,"comment":"Cut"}]});
    assert_eq!(
        call(edit.clone())?["plan"][1]["deactivated_loop_ids"][0],
        ids[0]["cue_id"]
    );
    assert_eq!(apply(edit)?["applied"], 3);
    let list = read()?;
    assert_eq!(list["cues"][0]["out_ms"], 2200);
    assert_eq!(list["cues"][0]["active"], false);
    assert_eq!(list["cues"][1]["active"], true);
    assert_eq!(list["cues"][1]["out_ms"], 4250);
    let second = call(json!({"op":"cue_list","track_id":"10001"}))?;
    assert_eq!(second["cues"][0]["cue_id"], ids[2]["cue_id"]);
    assert_eq!(second["cues"][0]["pad"], "B");
    assert_eq!(second["cues"][0]["out_ms"], 500);
    for bad in [
        json!({"track_id":"10000","position_ms":100,"end_ms":20}),
        json!({"track_id":"10001","position_ms":100,"pad":"D","active":true,"beats":1}),
    ] {
        assert!(call(json!({"op":"loop_bulk_create","items":[bad]})).is_err());
    }
    Ok(())
}
