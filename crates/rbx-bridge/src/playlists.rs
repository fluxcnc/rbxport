use super::{json, Library, Path, Result, Value, Writer};
use std::collections::HashSet;

pub fn handle(db: Library, q: &Value, dest: &Path) -> Result<Value> {
    let conn = db.connection();
    let op = q["op"].as_str().ok_or("Missing action")?;
    if op == "playlist_tags" {
        let tags = rbl_db::export_info::my_tags(conn)?;
        let term = q["query"].as_str().unwrap_or("").to_lowercase();
        let mut items = vec![];
        for tag in tags.iter().filter(|t| t.parent != "root") {
            let category = tags
                .iter()
                .find(|t| t.id == tag.parent)
                .map_or("", |t| t.name.as_str());
            if tag.name.to_lowercase().contains(&term) || category.to_lowercase().contains(&term) {
                items.push(json!({"id":tag.id,"name":tag.name,"category":category}));
            }
        }
        return Ok(json!({"tags":items}));
    }
    let nodes = {
        let mut stmt=conn.prepare("SELECT ID,Name,ParentID,Attribute FROM djmdPlaylist WHERE rb_local_deleted=0 ORDER BY ParentID,Seq")?;
        let rows=stmt.query_map([],|r| {
 let attr:i64=r.get(3)?;
 Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,Option<String>>(1)?.unwrap_or_default(),"parent":r.get::<_,String>(2)?,"kind":match attr{0=>"playlist",1=>"folder",4=>"smart",_=>"other"}}))
 })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let offset = q["offset"].as_u64().unwrap_or(0) as usize;
    let limit = q["limit"].as_u64().unwrap_or(100).min(500) as usize;
    if op == "playlist_list" {
        let term = q["query"].as_str().unwrap_or("").to_lowercase();
        let matches: Vec<_> = nodes
            .iter()
            .filter(|n| {
                n["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&term)
            })
            .collect();
        return Ok(
            json!({"total":matches.len(),"items":matches.iter().skip(offset).take(limit).collect::<Vec<_>>()}),
        );
    }
    let id = q["id"].as_str().unwrap_or("");
    let creating = op == "playlist_create";
    let node = if creating {
        Value::Null
    } else {
        nodes
            .iter()
            .find(|n| n["id"] == id)
            .ok_or("Unknown playlist")?
            .clone()
    };
    let smart = node["kind"] == "smart";
    let action = q["action"].as_str().unwrap_or("");
    let changing = matches!(action, "smart_create" | "smart_edit");
    let mut previous = Value::Null;
    let mut original = String::new();
    if smart && (op == "playlist_read" || changing) {
        original = conn.query_row(
            "SELECT SmartList FROM djmdPlaylist WHERE ID=?1",
            [id],
            |r| r.get(0),
        )?;
        let rule = rbl_index::SmartRule::parse(&original).ok_or("Unreadable smart rule")?;
        previous = crate::smart::describe(&rule)?;
        if op == "playlist_read" {
            let mut result = crate::smart::matches(&db, &rule, offset, limit)?;
            result["playlist"] = node;
            result["rule"] = previous;
            return Ok(result);
        }
    }
    if changing && !creating && !smart {
        return Err("Expected a smart playlist".into());
    }
    let proposed = if changing {
        Some(crate::smart::build(q)?)
    } else {
        None
    };
    let mut old = Vec::<String>::new();
    if !creating && node["kind"] == "playlist" {
        let mut stmt=conn.prepare("SELECT ContentID FROM djmdSongPlaylist WHERE PlaylistID=?1 AND rb_local_deleted=0 ORDER BY TrackNo,ID")?;
        for item in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            old.push(item?);
        }
    }
    if op == "playlist_read" {
        if node["kind"] != "playlist" {
            return Err("Only regular playlists have editable track lists".into());
        }
        let (l, _) = rbl_index::load(&db)?;
        let tracks:Vec<_>=old.iter().enumerate().skip(offset).take(limit).map(|(i,t)|match l.row_of(t){
 Some(row)=>json!({"position":i+1,"id":t,"title":l.title.get(row as usize),"artist":l.artist_name(row),"genre":l.genre_name(row),"label":l.label_name(row),"album":l.album_name(row)}),
 None=>json!({"position":i+1,"id":t,"missing":true})
 }).collect();
        return Ok(json!({"playlist":node,"total":old.len(),"tracks":tracks}));
    }

    let ids: Vec<String> = serde_json::from_value(q["ids"].clone())?;
    let name = q["name"].as_str().unwrap_or("").trim();
    let parent = q["parent"].as_str().unwrap_or("root");
    if !creating && !smart && node["kind"] != "playlist" && node["kind"] != "folder" {
        return Err("Special playlists are read-only".into());
    }
    if creating || action == "move" || action == "rename" {
        let target = if action == "rename" {
            node["parent"].as_str().unwrap_or("")
        } else {
            parent
        };
        let title = if action == "move" {
            node["name"].as_str().unwrap_or("")
        } else {
            name
        };
        if title.is_empty() || title.chars().count() > 255 || title.chars().any(char::is_control) {
            return Err("Invalid name".into());
        }
        let mut cursor = target;
        for _ in 0..=nodes.len() {
            if cursor == "root" {
                break;
            }
            if cursor == id {
                return Err("Cannot move into self or descendant".into());
            }
            cursor = nodes
                .iter()
                .find(|n| n["id"] == cursor && n["kind"] == "folder")
                .and_then(|n| n["parent"].as_str())
                .ok_or("Unknown parent folder")?;
        }
        if cursor != "root" {
            return Err("Invalid folder hierarchy".into());
        }
        if nodes.iter().any(|n| {
            n["id"] != id
                && n["parent"] == target
                && n["name"].as_str().unwrap_or("").to_lowercase() == title.to_lowercase()
        }) {
            return Err("Name already used in this folder".into());
        }
    }
    let supplied: HashSet<_> = ids.iter().collect();
    let current: HashSet<_> = old.iter().collect();
    if supplied.len() != ids.len() {
        return Err("Provide unique track IDs".into());
    }
    if !ids.is_empty() {
        let mut check =
            conn.prepare("SELECT 1 FROM djmdContent WHERE ID=?1 AND rb_local_deleted=0")?;
        for t in &ids {
            if !check.exists([t])? {
                return Err(format!("Unknown track {t}").into());
            }
        }
    }
    if !creating && !changing && !matches!(action, "rename" | "move") && node["kind"] != "playlist"
    {
        return Err("Select a regular playlist".into());
    }
    let count=match action{
 "smart_create"|"smart_edit"|"folder"|"rename"|"move" if ids.is_empty()=>old.len(),
 "create"|"replace"=>ids.len(),
 "add" if !ids.is_empty() && supplied.is_disjoint(&current)=>old.len()+ids.len(),
 "remove" if !ids.is_empty() && supplied.is_subset(&current)=>old.iter().filter(|t|!supplied.contains(t)).count(),
 "reorder" if supplied==current && ids.len()==old.len()=>ids.len(),
 _=>return Err("Check action and track IDs. Add new tracks, remove existing tracks or reorder all unique members.".into())
 };
    let mut plan = json!({"action":action,"target":node,"name":name,"parent":parent,"track_ids":ids,"before_count":old.len(),"after_count":count});
    if let Some(rule) = &proposed {
        plan = json!({"action":action,"target":node,"previous":previous,"rule":crate::smart::describe(rule)?});
        if creating {
            plan["name"] = json!(name);
            plan["parent"] = json!(parent);
        }
    }
    let token = blake3::hash(&serde_json::to_vec(&(
        &plan,
        &old,
        &original,
        db.location().master_db.clone(),
    ))?)
    .to_hex()
    .to_string();
    if q["commit"] != true {
        if let Some(rule) = &proposed {
            plan["matches"] = crate::smart::matches(&db, rule, 0, 10)?;
        }
        return Ok(json!({"plan":plan,"preview_token":token}));
    }
    if q["token"] != token {
        return Err("Preview missing or playlist changed. Preview again.".into());
    }
    let loc = db.location().clone();
    drop(db);
    let mut w = Writer::open(loc, dest)?;
    let mut out = id.to_owned();
    match action {
        "smart_create" => {
            let rule = proposed.ok_or("Missing rule")?;
            out = w.create_smart_playlist(name, parent, |new_id| {
                rule.to_xml(new_id.parse().unwrap_or(0))
            })?;
        }
        "smart_edit" => {
            let rule = proposed.ok_or("Missing rule")?;
            w.set_smart_list(id, &rule.to_xml(id.parse()?))?;
        }
        "folder" => out = w.create_folder(name, parent)?,
        "create" => {
            out = w.create_playlist(name, parent)?;
            if !ids.is_empty() {
                w.add_tracks(&out, &ids).map_err(|e| {
                    format!("Created playlist {out}, but adding tracks failed: {e}")
                })?;
            }
        }
        "rename" => {
            w.rename(id, name)?;
        }
        "move" => {
            w.move_to(id, parent, None)?;
        }
        "add" => {
            w.add_tracks(id, &ids)?;
        }
        "remove" => {
            w.remove_tracks(id, &ids)?;
        }
        "reorder" => {
            w.reorder(id, &ids)?;
        }
        "replace" => {
            w.set_tracks(id, &ids)?;
        }
        _ => return Err("Unsupported operation".into()),
    }
    if smart || changing {
        return Ok(json!({"id":out,"action":action,"backup_directory":dest}));
    }
    Ok(json!({"id":out,"action":action,"track_count":count,"backup_directory":dest}))
}

#[test]
fn playlist_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(tmp.path(), Default::default())?;
    let call = |q: Value| {
        handle(
            Library::open(loc.clone(), OpenMode::ReadOnly)?,
            &q,
            &tmp.path().join("backups"),
        )
    };
    let apply = |mut q: Value| {
        let preview = call(q.clone())?;
        q["token"] = preview["preview_token"].clone();
        q["commit"] = json!(true);
        call(q)
    };
    let folder = apply(json!({"op":"playlist_create","name":"Sets","action":"folder","ids":[]}))?
        ["id"]
        .clone();
    let id=apply(json!({"op":"playlist_create","name":"Test","action":"create","ids":["10000","10001"],"parent":folder}))?["id"].clone();
    let read = || call(json!({"op":"playlist_read","id":id}));
    assert_eq!(read()?["total"], 2);
    let mut rename = json!({"op":"playlist_edit","id":id,"action":"rename","name":"New","ids":[]});
    rename["token"] = call(rename.clone())?["preview_token"].clone();
    apply(json!({"op":"playlist_edit","id":id,"action":"add","ids":["10002"]}))?;
    rename["commit"] = json!(true);
    assert!(call(rename.clone()).is_err());
    rename["commit"] = json!(false);
    apply(rename)?;
    assert_eq!(read()?["playlist"]["name"], "New");
    apply(json!({"op":"playlist_edit","id":id,"action":"move","parent":"root","ids":[]}))?;
    assert_eq!(read()?["playlist"]["parent"], "root");
    apply(json!({"op":"playlist_edit","id":id,"action":"remove","ids":["10001"]}))?;
    assert_eq!(read()?["total"], 2);
    apply(json!({"op":"playlist_edit","id":id,"action":"reorder","ids":["10002","10000"]}))?;
    assert_eq!(read()?["tracks"][0]["id"], "10002");
    apply(json!({"op":"playlist_edit","id":id,"action":"replace","ids":["10001"]}))?;
    assert_eq!(read()?["tracks"][0]["id"], "10001");
    assert!(call(json!({"op":"playlist_edit","id":id,"action":"add","ids":["10001"]})).is_err());
    Ok(())
}

#[test]
fn smart_roundtrip() -> Result<()> {
    use rbl_db::{fixture, OpenMode};
    let tmp = tempfile::tempdir()?;
    let loc = fixture::build(tmp.path(), Default::default())?;
    let call = |q: Value| {
        handle(
            Library::open(loc.clone(), OpenMode::ReadOnly)?,
            &q,
            &tmp.path().join("backups"),
        )
    };
    let apply = |mut q: Value| {
        let preview = call(q.clone())?;
        q["token"] = preview["preview_token"].clone();
        q["commit"] = json!(true);
        call(q)
    };
    let create = json!({"op":"playlist_create","action":"smart_create","ids":[],"name":"Auto","logic":"all","conditions":[{"field":"rating","operator":"between","value":"0","upper":"5"}]});
    let id = apply(create)?["id"].clone();
    let read = || call(json!({"op":"playlist_read","id":id}));
    assert_eq!(read()?["total"], 40);
    let mut edit = json!({"op":"playlist_edit","action":"smart_edit","ids":[],"id":id,"logic":"any","conditions":[{"field":"bpm","operator":"between","value":"900.25","upper":"901"},{"field":"title","operator":"contains","value":"A&B <rare>"}]});
    let preview = call(edit.clone())?;
    apply(edit.clone())?;
    let saved = read()?;
    assert_eq!(saved["rule"], preview["plan"]["rule"]);
    assert_eq!(saved["total"], 0);
    edit["commit"] = json!(true);
    edit["token"] = preview["preview_token"].clone();
    assert!(call(edit).is_err());
    assert!(call(json!({"op":"playlist_edit","action":"replace","ids":[],"id":id})).is_err());
    apply(json!({"op":"playlist_edit","action":"rename","name":"Dynamic","ids":[],"id":id}))?;
    assert_eq!(read()?["playlist"]["name"], "Dynamic");
    assert_eq!(read()?["rule"], saved["rule"]);
    Ok(())
}
