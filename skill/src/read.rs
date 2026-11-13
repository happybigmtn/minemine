//! Reading a state back from the JSON a table's leaf commits to. Every reader answers None for
//! JSON it would not have written, and a game's `state_from_json` then checks that what it read
//! writes the same JSON again.
use mine_core::Json;

pub fn int(j: &Json, key: &str) -> Option<i64> {
    j.get(key)?.as_int()
}

pub fn index(j: &Json, key: &str) -> Option<usize> {
    usize::try_from(int(j, key)?).ok()
}

pub fn ints(j: &Json) -> Option<Vec<i64>> {
    j.as_arr()?.iter().map(Json::as_int).collect()
}

pub fn indexes(j: &Json) -> Option<Vec<usize>> {
    ints(j)?
        .into_iter()
        .map(|n| usize::try_from(n).ok())
        .collect()
}

pub fn bools(j: &Json) -> Option<Vec<bool>> {
    j.as_arr()?.iter().map(Json::as_bool).collect()
}

/// A list of strings or nulls: every seat's choice.
pub fn choices(j: &Json) -> Option<Vec<Option<String>>> {
    j.as_arr()?
        .iter()
        .map(|c| match c {
            Json::Null => Some(None),
            Json::Str(s) => Some(Some(s.clone())),
            _ => None,
        })
        .collect()
}

pub fn lists<T>(j: &Json, each: impl Fn(&Json) -> Option<T>) -> Option<Vec<T>> {
    j.as_arr()?.iter().map(each).collect()
}

/// `value`, or None for JSON null.
pub fn nullable<T>(j: &Json, each: impl Fn(&Json) -> Option<T>) -> Option<Option<T>> {
    match j {
        Json::Null => Some(None),
        other => each(other).map(Some),
    }
}

pub fn choices_json(v: &[Option<String>]) -> Json {
    Json::Arr(
        v.iter()
            .map(|c| c.as_ref().map_or(Json::Null, Json::from))
            .collect(),
    )
}

pub fn ints_json(v: &[i64]) -> Json {
    Json::arr(v.iter().copied())
}

pub fn seats_json(v: &[usize]) -> Json {
    Json::arr(v.iter().copied())
}

/// A whole-number option: the default when absent, refused when not a whole number in range.
pub fn option(o: &Json, key: &str, min: i64, max: i64, default: i64) -> Result<i64, String> {
    match o.get(key) {
        None => Ok(default),
        Some(Json::Int(v)) if (min..=max).contains(v) => Ok(*v),
        Some(_) => Err(format!("{key} must be a whole number from {min} to {max}")),
    }
}

/// Refuse an option the game does not know.
pub fn known(o: &Json, keys: &[&str]) -> Result<(), String> {
    let Some(map) = o.as_obj() else {
        return Err("options is an object".into());
    };
    match map.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => Err(format!("unknown option {k}")),
        None => Ok(()),
    }
}
