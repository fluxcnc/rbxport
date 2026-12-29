//! Previewed deletion of cues and playlists. rekordbox keeps deleted rows as tombstones, and so does this.
use super::{json, Library, Path, Result, Value, Writer};
use std::collections::{BTreeMap, HashSet};

fn token(db: &Library, plan: &Value) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(&(plan, &db.location().master_db))?).to_hex().to_string())
}

/// Playlists and folders to delete, each with everything inside it.
fn playlists(db: &Library, q: &Value) -> Result<(Vec<String>, Value)> {
    let mut stmt = db.connection().prepare(
        "SELECT p.ID, COALESCE(p.Name,''), p.ParentID, p.Attribute,
           (SELECT COUNT(*) FROM djmdSongPlaylist s WHERE s.PlaylistID=p.ID AND s.rb_local_deleted=0)
         FROM djmdPlaylist p WHERE p.rb_local_deleted=0 ORDER BY p.ParentID, p.Seq")?;
    let nodes: Vec<(String, String, String, i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let show = |n: &(String, String, String, i64, i64)| {
        let kind = match n.3 { 0 => "playlist", 1 => "folder", 4 => "smart", _ => "other" };
        let mut v = json!({"id":n.0,"name":n.1,"kind":kind});
        if n.3 == 0 {
            v["tracks"] = json!(n.4);
        }
        v
    };
    let ids = q["ids"].as_array().filter(|a| (1..=100).contains(&a.len())).ok_or("Supply 1 to 100 playlists")?;
    let (mut roots, mut seen, mut plan) = (vec![], HashSet::new(), vec![]);
    for id in ids {
        let id = id.as_str().ok_or("Expected playlist ID")?;
        let node = nodes.iter().find(|n| n.0 == id).ok_or_else(|| format!("Unknown playlist {id}"))?;
        if !seen.insert(id.to_owned()) {
            return Err(format!("{} is listed twice, or is inside a folder also being deleted", node.1).into());
        }
        let (mut inside, mut frontier) = (vec![], vec![id.to_owned()]);
        while let Some(parent) = frontier.pop() {
            for child in nodes.iter().filter(|n| n.2 == parent) {
                if !seen.insert(child.0.clone()) {
                    return Err(format!("{} is listed twice, or is inside a folder also being deleted", child.1).into());
                }
                frontier.push(child.0.clone());
                inside.push(show(child));
            }
        }
        let mut item = show(node);
        if node.3 == 1 {
            item["also_deletes"] = json!(inside);
        }
        plan.push(item);
        roots.push(id.to_owned());
    }
    Ok((roots, json!(plan)))
}

/// Cues to delete, from exact IDs or every cue of a kind on the tracks.
fn cues(db: &Library, q: &Value) -> Result<(Vec<String>, Value)> {
    let mut wanted: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
    for item in q["items"].as_array().filter(|a| !a.is_empty()).ok_or("Supply cues or tracks")? {
        let cues = wanted.entry(item["track_id"].as_str().ok_or("Missing track ID")?).or_default();
        if let Some(cue) = item["cue_id"].as_str() {
            cues.insert(cue);
        }
    }
    let kind = q["kind"].as_str().unwrap_or("");
    let (mut out, mut plan) = (vec![], vec![]);
    for (track, ids) in wanted {
        let state = super::cues::read(db, track).map_err(|e| format!("Track {track}: {e}"))?;
        let all = state["cues"].as_array().ok_or("Missing cues")?;
        if let Some(id) = ids.iter().find(|id| !all.iter().any(|c| c["cue_id"] == **id)) {
            return Err(format!("Cue {id} is not on track {track}").into());
        }
        let chosen: Vec<&Value> = all.iter().filter(|c| match kind {
            "" => c["cue_id"].as_str().is_some_and(|id| ids.contains(id)),
            "hot" => c["pad"].is_string(),
            "memory" => c["pad"].is_null(),
            _ => true,
        }).collect();
        if chosen.is_empty() {
            continue;
        }
        out.extend(chosen.iter().filter_map(|c| c["cue_id"].as_str().map(str::to_owned)));
        plan.push(json!({"track_id":track,"title":state["title"],"cues":chosen}));
    }
    Ok((out, json!(plan)))
}

pub fn handle(db: Library, q: &Value, dest: &Path) -> Result<Value> {
    let lists = q["op"] == "playlist_delete";
    let (ids, plan) = if lists { playlists(&db, q)? } else { cues(&db, q)? };
    let token = token(&db, &plan)?;
    if q["commit"] != true {
        let rows = plan.as_array().map_or(&[][..], Vec::as_slice);
        return Ok(json!({"deletes":ids.len(),"entries":rows.len(),"plan":rows.iter().take(100).collect::<Vec<_>>(),
            "not_listed":rows.len().saturating_sub(100),"preview_token":token}));
    }
    if q["token"] != token {
        return Err("The preview no longer matches the library. Preview again.".into());
    }
    let loc = db.location().clone();
    drop(db);
    let mut done = 0;
    if !ids.is_empty() {
        let mut w = Writer::open(loc, dest)?;
        for id in &ids {
            let result = if lists { w.delete_playlist(id) } else { w.delete_cue(id) };
            match result {
                Ok(changed) if changed.rows > 0 => done += 1,
                other => {
                    let error = other.err().map_or("It was already gone".into(), |e| e.to_string());
                    return Ok(json!({"complete":false,"deleted":done,"failed":id,"error":error,"remaining":ids.len()-done-1,"backup_directory":dest}));
                }
            }
        }
    }
    Ok(json!({"complete":true,"deleted":done,"backup_directory":dest}))
}

#[test]
fn delete_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(tmp.path(), Default::default())?;
    let call = |q: Value| super::run(Library::open(loc.clone(), OpenMode::ReadOnly)?, &q, &tmp.path().join("backup"));
    let apply = |mut q: Value| -> Result<Value> {
        q["token"] = call(q.clone())?["preview_token"].clone();
        q["commit"] = json!(true);
        call(q)
    };
    let track = fixture::track_id(0);
    let list = || -> Result<Vec<Value>> { Ok(call(json!({"op":"cue_list","track_id":track}))?["cues"].as_array().unwrap().clone()) };
    let old = list()?.len();
    fixture::set_tempo(&loc, 0, 12000)?;
    for (ms, pad) in [(5000, json!("O")), (6000, json!("P")), (7000, Value::Null)] {
        apply(json!({"op":"cue_create","track_id":track,"position_ms":ms,"pad":pad}))?;
    }
    let made = list()?;
    assert_eq!(made.len(), old + 3);
    let one = made.iter().find(|c| c["pad"] == "O").unwrap()["cue_id"].clone();
    let q = json!({"op":"cue_delete","items":[{"track_id":track,"cue_id":one}]});
    let preview = call(q.clone())?;
    assert_eq!(preview["deletes"], 1);
    let mut stale = q.clone();
    stale["commit"] = json!(true);
    stale["token"] = json!("wrong");
    assert!(call(stale).is_err());
    assert_eq!(apply(q.clone())?["deleted"], 1);
    assert!(call(q).is_err());
    assert_eq!(apply(json!({"op":"cue_delete","kind":"hot","items":[{"track_id":track}]}))?["complete"], true);
    assert!(list()?.iter().all(|c| c["pad"].is_null()) && list()?.iter().any(|c| c["position_ms"] == 7000));

    let folder = apply(json!({"op":"playlist_create","name":"Folder","parent":"root","action":"folder","ids":[]}))?["id"].clone();
    let inside = apply(json!({"op":"playlist_create","name":"Inside","parent":folder,"action":"create","ids":[track]}))?["id"].clone();
    assert!(call(json!({"op":"playlist_delete","ids":[folder, inside]})).is_err());
    let q = json!({"op":"playlist_delete","ids":[folder]});
    let shown = call(q.clone())?;
    assert_eq!(shown["plan"][0]["also_deletes"][0]["name"], "Inside");
    assert_eq!(shown["plan"][0]["also_deletes"][0]["tracks"], 1);
    let before = call(json!({"op":"playlist_list"}))?["total"].as_u64().unwrap();
    assert_eq!(apply(q)?["complete"], true);
    assert_eq!(call(json!({"op":"playlist_list"}))?["total"].as_u64().unwrap(), before - 2);
    assert!(call(json!({"op":"cue_list","track_id":track})).is_ok());
    Ok(())
}
