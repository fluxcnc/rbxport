use super::{json, Library, Path, Result, TrackField, Value, Writer};
use std::collections::HashSet;

fn normalize(field: &str, input: &Value) -> Result<Value> {
    if field == "rating" {
        let stars = input
            .as_u64()
            .filter(|v| *v <= 5)
            .ok_or("Rating must be an integer from 0 to 5")?;
        return Ok(json!(stars));
    }
    if field == "year" {
        let year = input.as_u64().filter(|v| *v <= 9999).ok_or("Year must be 0 to 9999; 0 clears it")?;
        return Ok(json!(year));
    }
    let text = input.as_str().ok_or("Expected text metadata")?;
    if text.contains('\0') || text.chars().count() > 2000 {
        return Err("Invalid text or more than 2000 characters".into());
    }
    match field {
        "title" if text.trim().is_empty() => Err("Title cannot be blank".into()),
        "title" | "comment" => Ok(json!(text)),
        "artist" | "album" | "genre" | "label" => Ok(json!(text.trim())),
        "color" if text.trim().is_empty() => Ok(json!("")),
        "color" => rbl_db::COLOR_NAMES.iter().find(|c| c.eq_ignore_ascii_case(text.trim())).map(|c| json!(c))
            .ok_or_else(|| format!("Color must be one of {}, or empty for none", rbl_db::COLOR_NAMES.join(", ")).into()),
        // The writer accepts only keys that already have a library row.
        "key" if !text.trim().is_empty() => Ok(json!(text.trim())),
        _ => Err(format!("Unsupported field {field}").into()),
    }
}

fn write(w: &mut Writer, id: &str, field: &str, value: &Value) -> Result<()> {
    match field {
        "rating" => w.set_rating(id, value.as_u64().ok_or("Missing rating")? as u8)?,
        "comment" => w.set_comment(id, value.as_str().ok_or("Missing comment")?)?,
        "year" => w.set_field(id, TrackField::Year, &value.as_u64().ok_or("Missing year")?.to_string())?,
        "color" => {
            let at = rbl_db::COLOR_NAMES.iter().position(|c| value == c);
            w.set_color_with_undo(id, at.map(|i| (i + 1).to_string()).as_deref())?.0
        }
        _ => w.set_field(
            id,
            TrackField::parse(field).ok_or("Unknown field")?,
            value.as_str().ok_or("Missing text")?,
        )?,
    };
    Ok(())
}

pub fn handle(
    db: Library,
    q: &Value,
    dest: &Path,
    lookup: impl Fn(&str) -> Option<Value>,
) -> Result<Value> {
    let groups = q["groups"]
        .as_array()
        .filter(|g| !g.is_empty())
        .ok_or("Supply at least one group")?;
    let mut seen = HashSet::new();
    let mut plan = vec![];
    let mut changes = vec![];
    for group in groups {
        let fields = group["fields"]
            .as_object()
            .filter(|m| !m.is_empty())
            .ok_or("Supply metadata fields")?;
        let tracks = group["track_ids"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or("Supply track IDs")?;
        for track in tracks {
            let id = track.as_str().ok_or("Expected track ID")?;
            if !seen.insert(id) {
                return Err(
                    format!("Duplicate track {id}. Combine its fields in one group.").into(),
                );
            }
            let row = lookup(id)
                .filter(|r| r["id"] == id)
                .ok_or_else(|| format!("Unknown track {id}"))?;
            let mut diff = json!({});
            for (field, input) in fields {
                let after = normalize(field, input)?;
                if row[field] == after {
                    continue;
                }
                diff[field] = json!({"before":row[field],"after":after});
                changes.push((id, field.as_str(), after));
            }
            if diff != json!({}) {
                plan.push(json!({"track_id":id,"title":row["title"],"artist":row["artist"],"fields":diff}));
            }
        }
    }
    let token = blake3::hash(&serde_json::to_vec(&(
        "metadata",
        groups,
        &plan,
        &db.location().master_db,
    ))?)
    .to_hex()
    .to_string();
    let mut report = json!({"tracks_changed":plan.len(),"tracks_unchanged":seen.len()-plan.len(),"field_changes":changes.len()});
    if q["commit"] != true {
        let offset = q["offset"].as_u64().unwrap_or(0) as usize;
        let page: Vec<_> = plan.iter().skip(offset).take(100).collect();
        report["preview_token"] = json!(token);
        report["offset"] = json!(offset);
        report["more"] = json!(offset.saturating_add(page.len()) < plan.len());
        report["plan"] = json!(page);
        report["commit_scope"] = json!("all pages");
        return Ok(report);
    }
    if q["token"] != token {
        return Err("Batch or stored metadata changed. Preview again.".into());
    }
    let loc = db.location().clone();
    drop(db);
    if !changes.is_empty() {
        let mut writer = Writer::open(loc, dest)?;
        report["backup_directory"] = json!(dest);
        if changes.iter().all(|(_, f, _)| *f == "rating") {
            let ratings = changes
                .iter()
                .map(|(id, _, v)| (id.to_string(), v.as_u64().unwrap() as u8))
                .collect::<Vec<_>>();
            writer.set_ratings(&ratings)?;
        } else {
            for (i, (id, field, after)) in changes.iter().enumerate() {
                if let Err(e) = write(&mut writer, id, field, after) {
                    return Ok(
                        json!({"complete":false,"applied_fields":i,"completed":changes[..i].iter().map(|(id,f,_)|json!([id,f])).collect::<Vec<_>>(),"failed":{"track_id":id,"field":field,"error":e.to_string()},"remaining_fields":changes.len()-i-1,"backup_directory":dest}),
                    );
                }
            }
        }
    }
    report["complete"] = json!(true);
    Ok(report)
}

#[test]
fn metadata_roundtrip() -> Result<()> {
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
        super::run(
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
    let all: Vec<_> = (0..110).map(fixture::track_id).collect();
    let mut batch = json!({"op":"metadata_bulk","groups":[{"track_ids":all,"fields":{"genre":"Test genre","label":"Demo label","rating":4}}]});
    let preview = call(batch.clone())?;
    assert_eq!(preview["plan"].as_array().unwrap().len(), 100);
    batch["offset"] = json!(100);
    let page = call(batch.clone())?;
    assert_eq!(page["plan"].as_array().unwrap().len(), 10);
    assert_eq!(page["preview_token"], preview["preview_token"]);
    assert_eq!(apply(batch.clone())?["complete"], true);
    assert_eq!(call(batch.clone())?["tracks_unchanged"], 110);
    batch["commit"] = json!(true);
    batch["token"] = preview["preview_token"].clone();
    assert!(call(batch).is_err());
    let ratings = json!({"op":"metadata_bulk","groups":[{"track_ids":all,"fields":{"rating":0}}]});
    assert_eq!(apply(ratings.clone())?["field_changes"], 110);
    assert_eq!(call(ratings)?["field_changes"], 0);
    let extra = json!({"op":"metadata_bulk","groups":[{"track_ids":["10003","10004"],"fields":{"year":1997,"color":"aqua"}}]});
    assert_eq!(apply(extra.clone())?["field_changes"], 4);
    assert_eq!(call(extra)?["field_changes"], 0);
    let found = call(json!({"op":"find","query":"10003","limit":1}))?["tracks"][0].clone();
    assert_eq!((&found["year"], &found["color"]), (&json!(1997), &json!("Aqua")));
    let clear = json!({"op":"metadata_bulk","groups":[{"track_ids":["10003"],"fields":{"year":0,"color":""}}]});
    assert_eq!(apply(clear.clone())?["field_changes"], 2);
    assert_eq!(call(clear)?["field_changes"], 0);
    assert!(call(json!({"op":"metadata_bulk","groups":[{"track_ids":["10003"],"fields":{"color":"Teal"}}]})).is_err());
    let mut mixed = json!({"op":"metadata_bulk","groups":[{"track_ids":["10000"],"fields":{"title":"New title","artist":"A & B","album":"Mix","comment":"New text"}},{"track_ids":["10001"],"fields":{"rating":5,"genre":""}}]});
    assert_eq!(apply(mixed.clone())?["complete"], true);
    assert_eq!(call(mixed.clone())?["field_changes"], 0);
    mixed["groups"][1]["fields"]["rating"] = json!(6);
    assert!(call(mixed.clone()).is_err());
    mixed["groups"][1]["fields"]["rating"] = json!(3);
    mixed["groups"][1]["track_ids"] = json!(["10000"]);
    assert!(call(mixed).is_err());
    Library::open(loc.clone(),OpenMode::ReadWrite)?.connection().execute_batch(
 "CREATE TRIGGER stop_title BEFORE UPDATE OF Title ON djmdContent WHEN NEW.ID='10000' BEGIN SELECT RAISE(ABORT,'fixture stop'); END;")?;
    let fail = json!({"op":"metadata_bulk","groups":[{"track_ids":["10001"],"fields":{"comment":"First"}},{"track_ids":["10000"],"fields":{"title":"Second"}},{"track_ids":["10002"],"fields":{"title":"Third"}}]});
    let report = apply(fail.clone())?;
    assert_eq!(report["complete"], false);
    assert_eq!(report["applied_fields"], 1);
    assert_eq!(report["failed"]["track_id"], "10000");
    assert_eq!(report["remaining_fields"], 1);
    assert_eq!(call(fail)?["tracks_changed"], 2);
    assert!(std::fs::read_dir(tmp.path().join("backup"))?
        .next()
        .is_some());
    Ok(())
}
