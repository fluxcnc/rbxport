use super::{json, Library, Path, Result, Value, Writer};
use rbl_db::write::{MyTagOperation, MY_TAG_LIMIT};
use std::collections::BTreeSet;

enum Change {
    Assign(String, Vec<String>, MyTagOperation),
    Rename(String, String),
    Move(String, String, usize),
}

impl Change {
    fn apply(self, w: &mut Writer) -> Result<()> {
        match self {
            Self::Assign(track, ids, mode) => {
                w.update_my_tags_with_undo(&track, &ids, mode)?;
            }
            Self::Rename(id, name) => {
                w.rename_my_tag(&id, &name)?;
            }
            Self::Move(id, parent, index) => {
                w.move_my_tag_with_undo(&id, &parent, index)?;
            }
        }
        Ok(())
    }
}

pub fn handle(db: Library, q: &Value, dest: &Path) -> Result<Value> {
    let conn = db.connection();
    let mut tags = rbl_db::export_info::my_tags(conn)?;
    let catalog: Vec<_> = tags
        .iter()
        .map(|t| json!([t.id, t.parent, t.name, t.seq, t.attribute]))
        .collect();
    let mut changes = Vec::new();
    let mut plan = vec![];
    let mut unchanged = 0;
    if q["op"] == "tag_bulk_assign" {
        let mut title = conn.prepare(
            "SELECT COALESCE(Title,'') FROM djmdContent WHERE ID=?1 AND rb_local_deleted=0",
        )?;
        let mut memberships = conn.prepare(
            "SELECT MyTagID FROM djmdSongMyTag WHERE ContentID=?1 AND rb_local_deleted=0",
        )?;
        let mut seen = BTreeSet::new();
        for group in q["groups"].as_array().ok_or("Missing groups")? {
            let ids: Vec<String> = serde_json::from_value(group["tag_ids"].clone())?;
            if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
                return Err("Duplicate tag ID".into());
            }
            for id in &ids {
                if !tags.iter().any(|t| t.id == *id && t.attribute == 0) {
                    return Err(format!("Unknown tag {id}").into());
                }
            }
            let action = group["action"].as_str().ok_or("Missing action")?;
            if ids.is_empty() && action != "replace" {
                return Err("Select tags to add or remove".into());
            }
            let tracks: Vec<String> = serde_json::from_value(group["track_ids"].clone())?;
            if tracks.is_empty() {
                return Err("Empty track selection".into());
            }
            for track in tracks {
                if !seen.insert(track.clone()) {
                    return Err(format!("Track {track} appears twice").into());
                }
                let name: String = title
                    .query_row([&track], |r| r.get(0))
                    .map_err(|e| format!("Track {track}: {e}"))?;
                let before = memberships
                    .query_map([&track], |r| r.get::<_, String>(0))?
                    .collect::<std::result::Result<BTreeSet<_>, _>>()?;
                let mut after = before.clone();
                let mode = match action {
                    "add" => {
                        after.extend(ids.iter().cloned());
                        MyTagOperation::Add
                    }
                    "remove" => {
                        for id in &ids {
                            after.remove(id);
                        }
                        MyTagOperation::Remove
                    }
                    "replace" => {
                        after = ids.iter().cloned().collect();
                        MyTagOperation::Replace
                    }
                    _ => return Err("Unknown assignment action".into()),
                };
                if before == after {
                    unchanged += 1;
                    continue;
                }
                plan.push(json!({"track_id":track,"title":name,"action":action,"before":before,"after":after}));
                changes.push(Change::Assign(track, ids.clone(), mode));
            }
        }
    } else {
        // Simulate the requested order so later edits see earlier names and positions.
        for edit in q["edits"].as_array().ok_or("Missing edits")? {
            let id = edit["tag_id"].as_str().ok_or("Missing tag ID")?;
            let at = tags
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| format!("Unknown tag or category {id}"))?;
            let t = &tags[at];
            let old_index = tags[..at]
                .iter()
                .filter(|other| other.parent == t.parent)
                .count();
            match edit["action"].as_str() {
                Some("rename") => {
                    let name = edit["name"].as_str().unwrap_or("").trim();
                    if name.is_empty() || name.chars().any(char::is_control) {
                        return Err("Invalid name".into());
                    }
                    if name == t.name {
                        unchanged += 1;
                        continue;
                    }
                    if tags.iter().any(|other| {
                        other.id != id
                            && other.parent == t.parent
                            && other.name.to_lowercase() == name.to_lowercase()
                    }) {
                        return Err(format!("Duplicate name {name}").into());
                    }
                    plan.push(json!({"tag_id":id,"action":"rename","before":t.name,"after":name}));
                    changes.push(Change::Rename(id.into(), name.into()));
                    tags[at].name = name.into();
                }
                Some("move") => {
                    let parent = edit["category_id"].as_str().ok_or("Missing category")?;
                    if t.attribute != 0 || !tags.iter().any(|c| c.attribute == 1 && c.id == parent)
                    {
                        return Err("Move requires a tag and destination category".into());
                    }
                    let siblings: Vec<_> = tags
                        .iter()
                        .filter(|other| other.id != id && other.parent == parent)
                        .collect();
                    if siblings.len() >= MY_TAG_LIMIT
                        || siblings
                            .iter()
                            .any(|other| other.name.to_lowercase() == t.name.to_lowercase())
                    {
                        return Err(format!("Category full or name conflict for {id}").into());
                    }
                    let index = if edit["index"].is_null() {
                        siblings.len()
                    } else {
                        edit["index"].as_u64().ok_or("Invalid index")? as usize
                    };
                    if index > siblings.len() {
                        return Err("Index outside category".into());
                    }
                    if t.parent == parent && index == old_index {
                        unchanged += 1;
                        continue;
                    }
                    plan.push(json!({"tag_id":id,"name":t.name,"action":"move","from":[t.parent,old_index],"to":[parent,index]}));
                    changes.push(Change::Move(id.into(), parent.into(), index));
                    let mut moved = tags.remove(at);
                    moved.parent = parent.into();
                    let pos = tags
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| t.parent == parent)
                        .nth(index)
                        .map_or(tags.len(), |(i, _)| i);
                    tags.insert(pos, moved);
                }
                _ => return Err("Expected rename or move".into()),
            }
        }
    }
    if changes.is_empty() && unchanged == 0 {
        return Err("Empty batch".into());
    }
    let token = blake3::hash(&serde_json::to_vec(&(
        &plan,
        &catalog,
        &db.location().master_db,
        &q["groups"],
        &q["edits"],
    ))?)
    .to_hex()
    .to_string();
    let total = changes.len();
    if q["commit"] != true {
        let offset = q["offset"].as_u64().unwrap_or(0) as usize;
        let page: Vec<_> = plan.iter().skip(offset).take(100).collect();
        return Ok(
            json!({"preview_token":token,"changes":total,"unchanged":unchanged,"offset":offset,"plan":page,"more":offset.saturating_add(page.len())<total,"commit_scope":"all pages"}),
        );
    }
    if q["token"] != token {
        return Err("Batch or library changed. Preview again.".into());
    }
    let loc = db.location().clone();
    drop(db);
    if total > 0 {
        let mut writer = Writer::open(loc, dest)?;
        for (i, change) in changes.into_iter().enumerate() {
            if let Err(e) = change.apply(&mut writer) {
                return Ok(
                    json!({"complete":false,"applied":i,"failed":plan[i],"error":e.to_string(),"remaining":total-i-1,"backup_directory":dest,"completed_items":&plan[..i]}),
                );
            }
        }
    }
    Ok(json!({"complete":true,"applied":total,"unchanged":unchanged,"backup_directory":dest}))
}

#[test]
fn bulk_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(
        tmp.path(),
        fixture::Shape {
            tracks: 110,
            ..Default::default()
        },
    )?;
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
    let peak = fixture::MY_TAG_PEAK;
    let warm = fixture::MY_TAG_WARM_UP;
    let category = fixture::MY_TAG_CATEGORY;
    let all: Vec<_> = (0..110).map(fixture::track_id).collect();
    let mut batch = json!({"op":"tag_bulk_assign","groups":[{"action":"replace","track_ids":all,"tag_ids":[peak,warm]}]});
    let first = call(batch.clone())?;
    assert_eq!(first["more"], true);
    batch["offset"] = json!(100);
    let second = call(batch.clone())?;
    assert_eq!(first["preview_token"], second["preview_token"]);
    assert_eq!(second["more"], false);
    assert_eq!(apply(batch.clone())?["applied"], first["changes"]);
    assert_eq!(call(batch.clone())?["changes"], 0);
    batch["commit"] = json!(true);
    batch["token"] = first["preview_token"].clone();
    assert!(call(batch).is_err());
    let mixed = json!({"op":"tag_bulk_assign","groups":[{"action":"remove","track_ids":["10000","10001"],"tag_ids":[warm]},{"action":"replace","track_ids":["10002"],"tag_ids":[]}]});
    assert_eq!(apply(mixed.clone())?["applied"], 3);
    let mut restore = json!({"op":"tag_bulk_assign","groups":[{"action":"add","track_ids":["10000","10001","10002"],"tag_ids":[warm]}]});
    assert_eq!(call(restore.clone())?["plan"][0]["before"], json!([peak]));
    restore["groups"][0]["track_ids"] = json!(["10000", "10000"]);
    assert!(call(restore.clone()).is_err());
    restore["groups"][0]["track_ids"] = json!(["10000", "10001", "10002"]);
    let edits = json!({"op":"tag_bulk_edit","edits":[{"action":"rename","tag_id":peak,"name":"High"},{"action":"move","tag_id":warm,"category_id":category,"index":0},{"action":"rename","tag_id":category,"name":"Mood"}]});
    assert_eq!(apply(edits.clone())?["applied"], 3);
    assert_eq!(call(edits)?["changes"], 0);
    let clash = json!({"op":"tag_bulk_edit","edits":[{"action":"rename","tag_id":peak,"name":"Same"},{"action":"rename","tag_id":warm,"name":"Same"}]});
    assert!(call(clash).is_err());
    Library::open(loc.clone(),OpenMode::ReadWrite)?.connection().execute_batch(
 "CREATE TRIGGER fail_assignment BEFORE INSERT ON djmdSongMyTag WHEN NEW.ContentID='10001' BEGIN SELECT RAISE(ABORT,'fixture stop'); END;")?;
    let failed = apply(restore.clone())?;
    assert_eq!(failed["complete"], false);
    assert_eq!(failed["applied"], 1);
    assert_eq!(failed["failed"]["track_id"], "10001");
    assert_eq!(failed["remaining"], 1);
    assert_eq!(call(restore)?["changes"], 2);
    Ok(())
}
