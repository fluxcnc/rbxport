use super::{json, Library, Result, Value};
use rbl_index::smart::{Condition, Group, Item, Logic, Operator, Property, SmartRule};
const OPS: [&str; 11] = [
    "equals",
    "not_equals",
    "greater",
    "less",
    "between",
    "in_last",
    "not_in_last",
    "contains",
    "not_contains",
    "starts_with",
    "ends_with",
];
const ALIASES: [(&str, &str); 9] = [
    ("title", "name"),
    ("comment", "comments"),
    ("composer", "producer"),
    ("remixer", "remixedBy"),
    ("color", "grouping"),
    ("play_count", "counter"),
    ("date_added", "stockDate"),
    ("date_created", "dateCreated"),
    ("date_released", "dateReleased"),
];

pub fn build(q: &Value) -> Result<SmartRule> {
    let logic = match q["logic"].as_str() {
        Some("all") => Logic::All,
        Some("any") => Logic::Any,
        _ => return Err("Expected all or any".into()),
    };
    let mut items = Vec::new();
    for c in q["conditions"].as_array().ok_or("Expected conditions")? {
        let field = c["field"].as_str().ok_or("Missing field")?;
        let prop =
            Property::from_name(ALIASES.iter().find(|p| p.0 == field).map_or(field, |p| p.1));
        let index = OPS
            .iter()
            .position(|op| c["operator"] == *op)
            .ok_or("Unknown operator")?
            + 1;
        let op = Operator::from_code(&index.to_string()).ok_or("Invalid operator")?;
        let valid = match prop {
            Property::Unsupported => false,
            Property::MyTag => matches!(index, 8 | 9),
            Property::Color => index <= 2,
            Property::Bpm
            | Property::Rating
            | Property::Year
            | Property::Duration
            | Property::PlayCount => index <= 5,
            Property::DateAdded | Property::DateCreated | Property::DateReleased => index <= 7,
            _ => index <= 2 || index >= 8,
        };
        if !valid {
            return Err(format!("Invalid operator for {field}").into());
        }
        let value = c["value"].as_str().ok_or("Missing value")?;
        let upper = c["upper"].as_str().unwrap_or("");
        let unit = c["unit"].as_str().unwrap_or("");
        if (index == 5) != (!upper.is_empty()) || (matches!(index, 6 | 7) != (!unit.is_empty())) {
            return Err("Supply upper only for between and unit only for relative dates".into());
        }
        items.push(Item::Condition(Condition::from_editor(
            prop, op, value, upper, unit,
        )));
    }
    if items.is_empty() {
        return Err("At least one condition required".into());
    }
    Ok(SmartRule {
        root: Group { logic, items },
    })
}

pub fn describe(rule: &SmartRule) -> Result<Value> {
    if rule.unsupported() != 0 {
        return Err("Unsupported existing conditions. Edit in rekordbox.".into());
    }
    let mut conditions = vec![];
    for item in &rule.root.items {
        let Item::Condition(c) = item else {
            return Err("Nested rule groups cannot be edited safely".into());
        };
        let native = c.property.name();
        let field = ALIASES
            .iter()
            .find(|p| p.1 == native)
            .map_or(native, |p| p.0);
        let (value, upper, unit) = c.editor_values();
        let op = OPS[c.operator.code().parse::<usize>()? - 1];
        conditions
            .push(json!({"field":field,"operator":op,"value":value,"upper":upper,"unit":unit}));
    }
    Ok(json!({"logic":if rule.root.logic==Logic::All{"all"}else{"any"},"conditions":conditions}))
}
pub fn matches(db: &Library, rule: &SmartRule, offset: usize, limit: usize) -> Result<Value> {
    let (l, _) = rbl_index::load(db)?;
    let rows = rule.evaluate(&l);
    let tracks:Vec<_>=rows.iter().skip(offset).take(limit).map(|&row|{
 let i=row as usize;
 json!({"id":l.ids[i].to_string(),"title":l.title.get(i),"artist":l.artist_name(row),"bpm":l.bpm_x100[i] as f64/100.})
 }).collect();
    Ok(json!({"total":rows.len(),"tracks":tracks}))
}
