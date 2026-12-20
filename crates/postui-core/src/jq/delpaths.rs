//! jq's `delpaths` over jaq's values (#346 review round 3): the paths an
//! entry finds are taken with jaq's `path`, and deleted here the way jq 1.7
//! deletes them (`src/jv_aux.c`: `jv_delpaths`, `delpaths_sorted`,
//! `jv_dels`), since jaq's own `del` and `delpaths` fail through a null
//! and past an array's end, and delete several array items one after the
//! other. Paths jaq's `path` refuses never reach here.

use std::collections::HashSet;

use jaq_json::{Num, Rc, Val};

/// `value` with every path of `paths` deleted, as jq's `delpaths` deletes
/// them: sorted, the paths under one key deleted inside it, and a
/// container's own keys deleted in one pass judged against it as it was.
/// A step its parent doesn't hold (a missing key, an index out of range, a
/// null parent) deletes nothing. `None` where jq's fails: deleting from a
/// string, number or boolean, or with a key of the wrong kind.
pub(super) fn delpaths(value: Val, paths: &[Val]) -> Option<Val> {
    let mut paths: Vec<&[Val]> = paths
        .iter()
        .map(|path| match path {
            Val::Arr(steps) => Some(steps.as_slice()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    if paths.is_empty() {
        return Some(value);
    }
    paths.sort();
    // The empty path sorts first: the whole value goes, as in jq.
    if paths[0].is_empty() {
        return Some(Val::Null);
    }
    sorted(value, &paths, 0)
}

/// jq's `delpaths_sorted`: `paths` sorted, each longer than `depth`.
fn sorted(mut value: Val, paths: &[&[Val]], depth: usize) -> Option<Val> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < paths.len() {
        let key = &paths[i][depth];
        let end = i + paths[i..].iter().take_while(|path| &path[depth] == key).count();
        // The shortest path under `key` sorts first: when it ends here,
        // the key goes whole and the longer ones don't matter.
        if paths[i].len() == depth + 1 {
            keys.push(key);
        } else {
            let inner = get(&value, key)?;
            if !matches!(inner, Val::Null) {
                let inner = sorted(inner, &paths[i..end], depth + 1)?;
                value = set(value, key, inner)?;
            }
        }
        i = end;
    }
    dels(value, &keys)
}

/// jq's `jv_get` for one step: `Null` where the parent doesn't hold it.
fn get(value: &Val, key: &Val) -> Option<Val> {
    Some(match (value, key) {
        (Val::Obj(map), Val::TStr(_) | Val::BStr(_)) => map.get(key).cloned().unwrap_or_default(),
        (Val::Arr(items), Val::Num(n)) => {
            index(items.len(), n).map(|i| items[i].clone()).unwrap_or_default()
        }
        (Val::Arr(items), Val::Obj(_)) => {
            let (start, end) = slice(items.len(), key)?;
            Val::Arr(Rc::new(items[start..end].to_vec()))
        }
        (Val::Null, Val::TStr(_) | Val::BStr(_) | Val::Num(_) | Val::Obj(_)) => Val::Null,
        _ => return None,
    })
}

/// jq's `jv_set` for a step [`get`] found something at.
fn set(value: Val, key: &Val, inner: Val) -> Option<Val> {
    Some(match (value, key) {
        (Val::Obj(mut map), Val::TStr(_) | Val::BStr(_)) => {
            Rc::make_mut(&mut map).insert(key.clone(), inner);
            Val::Obj(map)
        }
        (Val::Arr(mut items), Val::Num(n)) => {
            let i = index(items.len(), n)?;
            Rc::make_mut(&mut items)[i] = inner;
            Val::Arr(items)
        }
        (Val::Arr(mut items), Val::Obj(_)) => {
            let (start, end) = slice(items.len(), key)?;
            let Val::Arr(inner) = inner else {
                return None;
            };
            Rc::make_mut(&mut items).splice(start..end, inner.iter().cloned());
            Val::Arr(items)
        }
        _ => return None,
    })
}

/// jq's `jv_dels`: `keys` deleted from `value` in one pass, each judged
/// against `value` as it was.
fn dels(value: Val, keys: &[&Val]) -> Option<Val> {
    if keys.is_empty() {
        return Some(value);
    }
    match value {
        Val::Null => Some(Val::Null),
        Val::Arr(items) => {
            let mut gone = vec![false; items.len()];
            for key in keys {
                match key {
                    Val::Num(n) => {
                        if let Some(i) = index(items.len(), n) {
                            gone[i] = true;
                        }
                    }
                    Val::Obj(_) => {
                        let (start, end) = slice(items.len(), key)?;
                        gone[start..end].fill(true);
                    }
                    _ => return None,
                }
            }
            let kept = items.iter().zip(gone).filter(|(_, gone)| !gone).map(|(item, _)| item);
            Some(Val::Arr(Rc::new(kept.cloned().collect())))
        }
        Val::Obj(mut map) => {
            if keys.iter().any(|key| !matches!(key, Val::TStr(_) | Val::BStr(_))) {
                return None;
            }
            let keys: HashSet<&Val> = keys.iter().copied().collect();
            Rc::make_mut(&mut map).retain(|key, _| !keys.contains(key));
            Some(Val::Obj(map))
        }
        _ => None,
    }
}

/// An index as jq reads one: cut to an integer, a negative one counted
/// from the end; `None` past either end.
fn index(len: usize, n: &Num) -> Option<usize> {
    let mut i = number(n).trunc();
    if i < 0.0 {
        i += len as f64;
    }
    (0.0 <= i && i < len as f64).then_some(i as usize)
}

/// A slice step's range, as jq's `parse_slice` reads it: negative bounds
/// counted from the end, both kept inside the array, a fractional end
/// rounded up. jaq writes an open bound by leaving its key out, jq as
/// null; both mean the array's edge. `None` for a bound that isn't a
/// number.
fn slice(len: usize, key: &Val) -> Option<(usize, usize)> {
    let Val::Obj(bounds) = key else {
        return None;
    };
    let len_f = len as f64;
    let bound = |name: &str, open: f64| match bounds.get(&Val::from(name.to_string())) {
        None | Some(Val::Null) => Some(open),
        Some(Val::Num(n)) => Some(number(n)),
        Some(_) => None,
    };
    let (mut start, mut end) = (bound("start", 0.0)?, bound("end", len_f)?);
    if start < 0.0 {
        start += len_f;
    }
    if end < 0.0 {
        end += len_f;
    }
    let start = start.clamp(0.0, len_f);
    let end = end.min(len_f).max(start);
    Some((start as usize, end.ceil() as usize))
}

/// A number as jq holds it, a double. jaq keeps an integer exact, and a
/// big or decimal one as text.
fn number(n: &Num) -> f64 {
    match n {
        Num::Int(i) => *i as f64,
        Num::Float(f) => *f,
        other => other.to_string().parse().unwrap_or(f64::NAN),
    }
}
