use super::{json, Library, Path, Result, Value, Writer};
use rbl_db::write::{MyTagOperation, MY_TAG_LIMIT};
use std::collections::BTreeSet;

pub fn handle(db: Library, q: &Value, dest: &Path) -> Result<Value> {
    let conn = db.connection();
    let tags = rbl_db::export_info::my_tags(conn)?;
    let op = q["op"].as_str().ok_or("Missing operation")?;
    let id = q["id"].as_str().unwrap_or("");
    let category = q["category"].as_str().unwrap_or("");
    let name = q["name"].as_str().unwrap_or("").trim();
    let track = q["track"].as_str().unwrap_or("");
    let ids: Vec<String> = serde_json::from_value(q["ids"].clone())?;
    let catalog:Vec<_>=tags.iter().map(|t|json!({"id":t.id,"name":t.name,"parent":t.parent,"seq":t.seq,"category":t.attribute==1})).collect();
    let mut plan = json!({"action":op});
    let mut index = 0;
    if op == "tag_list" || op == "tag_assign" {
        let mut assigned = BTreeSet::<String>::new();
        if !track.is_empty() {
            let title: String = conn
                .query_row(
                    "SELECT COALESCE(Title,'') FROM djmdContent WHERE ID=?1 AND rb_local_deleted=0",
                    [track],
                    |r| r.get(0),
                )
                .map_err(|_| "Unknown track")?;
            let mut stmt = conn.prepare(
                "SELECT MyTagID FROM djmdSongMyTag WHERE ContentID=?1 AND rb_local_deleted=0",
            )?;
            for t in stmt.query_map([track], |r| r.get(0))? {
                assigned.insert(t?);
            }
            plan["track"] = json!({"id":track,"title":title});
            plan["assigned_ids"] = json!(assigned);
        }
        if op == "tag_list" {
            let query = q["query"].as_str().unwrap_or("").to_lowercase();
            let mut groups = vec![];
            for c in tags.iter().filter(|t| t.attribute == 1) {
                let matches = c.name.to_lowercase().contains(&query);
                let items:Vec<_>=tags.iter().filter(|t|t.parent==c.id && (matches||t.name.to_lowercase().contains(&query))).map(|t|json!({"id":t.id,"name":t.name,"assigned":if track.is_empty(){Value::Null}else{json!(assigned.contains(&t.id))}})).collect();
                if matches || !items.is_empty() {
                    groups.push(json!({"id":c.id,"name":c.name,"tags":items}));
                }
            }
            plan["categories"] = json!(groups);
            return Ok(plan);
        }
        if track.is_empty() {
            return Err("Provide a track ID".into());
        }
        let mut after = assigned.clone();
        let mode = q["mode"].as_str().ok_or("Missing assignment mode")?;
        if mode == "replace" {
            after.clear()
        } else if ids.is_empty() {
            return Err("Select at least one tag".into());
        }
        for tid in &ids {
            if !tags.iter().any(|t| t.id == *tid && t.attribute == 0) {
                return Err(format!("Unknown tag {tid}").into());
            }
            match mode {
                "add" | "replace" => {
                    after.insert(tid.clone());
                }
                "remove" => {
                    after.remove(tid);
                }
                _ => return Err("Invalid assignment mode".into()),
            }
        }
        plan["mode"] = json!(mode);
        plan["tag_ids"] = json!(ids);
        plan["after_ids"] = json!(after);
    } else {
        let node = tags.iter().find(|t| t.id == id);
        if op != "tag_create" {
            let t = node.ok_or("Unknown tag or category")?;
            plan["target"] = json!({"id":id,"name":t.name,"parent":t.parent});
        }
        if matches!(op, "tag_create" | "tag_rename" | "tag_move") {
            let mut parent = category;
            let mut title = name;
            if op == "tag_rename" {
                parent = &node.ok_or("Missing target")?.parent;
            }
            if op == "tag_move" {
                let t = node.ok_or("Missing target")?;
                if t.attribute != 0 {
                    return Err("Only tags can move between categories".into());
                }
                title = &t.name;
            }
            if title.is_empty() || title.chars().any(char::is_control) {
                return Err("Invalid tag name".into());
            }
            if tags.iter().any(|t| {
                t.parent == parent && t.id != id && t.name.to_lowercase() == title.to_lowercase()
            }) {
                return Err("Name already in use in destination".into());
            }
            if op != "tag_rename" {
                let c = tags
                    .iter()
                    .find(|t| t.id == parent && t.attribute == 1)
                    .ok_or("Unknown category")?;
                let count = tags
                    .iter()
                    .filter(|t| t.parent == parent && t.id != id)
                    .count();
                if count >= MY_TAG_LIMIT {
                    return Err("Category full".into());
                }
                index = q["index"].as_u64().map_or(count, |n| n as usize);
                if index > count {
                    return Err("Index outside destination".into());
                }
                plan["destination"] = json!({"id":parent,"name":c.name,"index":index});
            }
            plan["name"] = json!(title);
        } else if op == "tag_reorder" {
            let parent = &node.ok_or("Missing target")?.parent;
            let before: Vec<_> = tags
                .iter()
                .filter(|t| t.parent == *parent)
                .map(|t| t.id.clone())
                .collect();
            if before.len() != ids.len()
                || before.iter().collect::<BTreeSet<_>>() != ids.iter().collect()
            {
                return Err("Supply every sibling ID once".into());
            }
            plan["before"] = json!(before);
            plan["after"] = json!(ids);
        } else {
            return Err("Unsupported My Tag operation".into());
        }
    }
    let token = blake3::hash(&serde_json::to_vec(&(
        &plan,
        &catalog,
        &db.location().master_db,
    ))?)
    .to_hex()
    .to_string();
    if q["commit"] != true {
        return Ok(json!({"plan":plan,"preview_token":token}));
    }
    if q["token"] != token {
        return Err("Preview missing or out of date. Preview again.".into());
    }
    let loc = db.location().clone();
    drop(db);
    let mut w = Writer::open(loc, dest)?;
    match op {
        "tag_create" => {
            let made = w.create_my_tag(category)?;
            if made.name != name {
                w.rename_my_tag(&made.id, name).map_err(|e| {
                    format!(
                        "Created {} with ID {} but naming failed: {e}",
                        made.name, made.id
                    )
                })?;
            }
            plan["id"] = json!(made.id);
        }
        "tag_rename" => {
            w.rename_my_tag(id, name)?;
        }
        "tag_move" => {
            w.move_my_tag_with_undo(id, category, index)?;
        }
        "tag_reorder" => {
            w.reorder_my_tags_with_undo(&ids)?;
        }
        "tag_assign" => {
            let mode = match q["mode"].as_str() {
                Some("add") => MyTagOperation::Add,
                Some("remove") => MyTagOperation::Remove,
                Some("replace") => MyTagOperation::Replace,
                _ => return Err("Invalid mode".into()),
            };
            w.update_my_tags_with_undo(track, &ids, mode)?;
        }
        _ => return Err("Unsupported action".into()),
    }
    Ok(json!({"applied":plan,"backup_directory":dest}))
}

#[test]
fn tags_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(tmp.path(), Default::default())?;
    let category = fixture::MY_TAG_CATEGORY;
    let peak = fixture::MY_TAG_PEAK;
    let warm = fixture::MY_TAG_WARM_UP;
    let track = fixture::track_id(0);
    Library::open(loc.clone(),OpenMode::ReadWrite)?.connection().execute(
 "INSERT INTO djmdMyTag (ID,Seq,Name,Attribute,ParentID,created_at,updated_at) VALUES ('888888',2,'Other',1,'root',datetime('now'),datetime('now'))",[])?;
    let call = |q: Value| {
        handle(
            Library::open(loc.clone(), OpenMode::ReadOnly)?,
            &q,
            &tmp.path().join("backup"),
        )
    };
    let apply = |mut q: Value| {
        let preview = call(q.clone())?;
        q["token"] = preview["preview_token"].clone();
        q["commit"] = json!(true);
        call(q)
    };
    let read = || call(json!({"op":"tag_list","track":track,"ids":[]}));
    let create = json!({"op":"tag_create","category":category,"name":"Late night","ids":[]});
    let id = apply(create.clone())?["applied"]["id"].clone();
    assert!(call(create).is_err());
    let mut rename = json!({"op":"tag_rename","id":id,"name":"After hours","ids":[]});
    rename["token"] = call(rename.clone())?["preview_token"].clone();
    apply(json!({"op":"tag_reorder","id":id,"ids":[id,warm,peak]}))?;
    assert_eq!(read()?["categories"][0]["tags"][0]["id"], id);
    rename["commit"] = json!(true);
    assert!(call(rename.clone()).is_err());
    rename["commit"] = json!(false);
    apply(rename)?;
    apply(json!({"op":"tag_rename","id":"888888","name":"Mood","ids":[]}))?;
    apply(json!({"op":"tag_move","id":id,"category":"888888","index":0,"ids":[]}))?;
    apply(json!({"op":"tag_reorder","id":"888888","ids":["888888",category]}))?;
    assert_eq!(read()?["categories"][0]["name"], "Mood");
    assert_eq!(read()?["categories"][0]["tags"][0]["name"], "After hours");
    let assign = |mode: &str, ids: Value| {
        apply(json!({"op":"tag_assign","track":track,"mode":mode,"ids":ids}))
    };
    assign("replace", json!([peak]))?;
    assign("add", json!([id]))?;
    assert_eq!(read()?["assigned_ids"].as_array().unwrap().len(), 2);
    assign("remove", json!([id]))?;
    assert_eq!(read()?["assigned_ids"], json!([peak]));
    assign("replace", json!([]))?;
    assert_eq!(read()?["assigned_ids"], json!([]));
    assert!(assign("add", json!([category])).is_err());
    Ok(())
}
