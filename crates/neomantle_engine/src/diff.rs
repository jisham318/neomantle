//! JSON comparison of resource inputs and outputs.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::plan::FieldChange;

/// Structural equality that ignores object key order. Two integers compare exactly; a number
/// that went through a float on one side (`1` vs `1.0`, as can happen after a YAML round trip)
/// compares by value.
pub(crate) fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if x == y {
                return true;
            }
            let both_integers = (x.is_i64() || x.is_u64()) && (y.is_i64() || y.is_u64());
            if both_integers {
                return false;
            }
            match (x.as_f64(), y.as_f64()) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| values_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, x)| y.get(key).is_some_and(|y| values_equal(x, y)))
        }
        _ => a == b,
    }
}

/// Field-level differences between two inputs objects, as dotted paths (`configuration.name`,
/// `thumbnails[1].altText`), sorted by key. Arrays are compared element by element. A field that
/// exists on one side only has `None` on the other; objects and arrays on one side only are
/// reported leaf by leaf. `None` for a whole side means "the resource does not exist there".
pub(crate) fn diff_inputs(before: Option<&Value>, after: Option<&Value>) -> Vec<FieldChange> {
    let mut changes = Vec::new();
    walk(String::new(), before, after, &mut changes);
    changes
}

fn child_path(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

fn is_empty_container(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn walk(path: String, before: Option<&Value>, after: Option<&Value>, out: &mut Vec<FieldChange>) {
    let before_obj = before.and_then(Value::as_object);
    let after_obj = after.and_then(Value::as_object);
    let before_arr = before.and_then(Value::as_array);
    let after_arr = after.and_then(Value::as_array);

    // Recurse when both sides are the same kind of container, or when one side is a non-empty
    // container and the other side is absent altogether.
    let objects = match (before, after) {
        (Some(_), Some(_)) => before_obj.is_some() && after_obj.is_some(),
        (Some(b), None) => before_obj.is_some() && !is_empty_container(b),
        (None, Some(a)) => after_obj.is_some() && !is_empty_container(a),
        (None, None) => false,
    };
    if objects {
        let keys: BTreeSet<&String> = before_obj
            .into_iter()
            .flat_map(|m| m.keys())
            .chain(after_obj.into_iter().flat_map(|m| m.keys()))
            .collect();
        for key in keys {
            walk(
                child_path(&path, key),
                before_obj.and_then(|m| m.get(key)),
                after_obj.and_then(|m| m.get(key)),
                out,
            );
        }
        return;
    }

    let arrays = match (before, after) {
        (Some(_), Some(_)) => before_arr.is_some() && after_arr.is_some(),
        (Some(b), None) => before_arr.is_some() && !is_empty_container(b),
        (None, Some(a)) => after_arr.is_some() && !is_empty_container(a),
        (None, None) => false,
    };
    if arrays {
        let len = before_arr
            .map_or(0, Vec::len)
            .max(after_arr.map_or(0, Vec::len));
        for i in 0..len {
            walk(
                format!("{path}[{i}]"),
                before_arr.and_then(|items| items.get(i)),
                after_arr.and_then(|items| items.get(i)),
                out,
            );
        }
        return;
    }

    let equal = match (before, after) {
        (Some(b), Some(a)) => values_equal(b, a),
        (None, None) => true,
        _ => false,
    };
    if !equal {
        out.push(FieldChange {
            path,
            before: before.cloned(),
            after: after.cloned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn change(path: &str, before: Option<Value>, after: Option<Value>) -> FieldChange {
        FieldChange {
            path: path.to_owned(),
            before,
            after,
        }
    }

    #[test]
    fn equality_ignores_key_order_and_integer_float_spelling() {
        let a: Value = serde_json::from_str(r#"{"a":1,"b":{"x":[1,2],"y":null}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"b":{"y":null,"x":[1.0,2]},"a":1}"#).unwrap();
        assert!(values_equal(&a, &b));
    }

    #[test]
    fn equality_is_strict_about_everything_else() {
        assert!(!values_equal(&json!({"a": null}), &json!({})));
        assert!(!values_equal(&json!([1, 2]), &json!([2, 1])));
        assert!(!values_equal(&json!(1), &json!("1")));
        assert!(!values_equal(
            &json!(9007199254740993u64),
            &json!(9007199254740992u64)
        ));
        assert!(!values_equal(&json!(0.5), &json!(0.25)));
    }

    #[test]
    fn nested_paths_are_dotted_and_sorted() {
        let before = json!({"name": "A", "configuration": {"genre": "all", "maxPlayers": 10}});
        let after = json!({"configuration": {"maxPlayers": 20, "genre": "all"}, "name": "B"});
        assert_eq!(
            diff_inputs(Some(&before), Some(&after)),
            vec![
                change("configuration.maxPlayers", Some(json!(10)), Some(json!(20))),
                change("name", Some(json!("A")), Some(json!("B"))),
            ]
        );
    }

    #[test]
    fn added_and_removed_fields_have_none_on_the_other_side() {
        let before = json!({"gone": 1, "kept": true, "nested": {"gone": "x"}});
        let after = json!({"kept": true, "nested": {}, "new": {"a": {"b": 2}}});
        assert_eq!(
            diff_inputs(Some(&before), Some(&after)),
            vec![
                change("gone", Some(json!(1)), None),
                change("nested.gone", Some(json!("x")), None),
                change("new.a.b", None, Some(json!(2))),
            ]
        );
    }

    #[test]
    fn arrays_are_compared_by_index() {
        let before = json!({"thumbnails": [{"fileHash": "a"}, {"fileHash": "b", "altText": "x"}]});
        let after =
            json!({"thumbnails": [{"fileHash": "a"}, {"fileHash": "c"}, {"fileHash": "d"}]});
        assert_eq!(
            diff_inputs(Some(&before), Some(&after)),
            vec![
                change("thumbnails[1].altText", Some(json!("x")), None),
                change("thumbnails[1].fileHash", Some(json!("b")), Some(json!("c"))),
                change("thumbnails[2].fileHash", None, Some(json!("d"))),
            ]
        );
        let shorter = json!({"thumbnails": [{"fileHash": "a"}]});
        assert_eq!(
            diff_inputs(Some(&before), Some(&shorter)),
            vec![
                change("thumbnails[1].altText", Some(json!("x")), None),
                change("thumbnails[1].fileHash", Some(json!("b")), None),
            ]
        );
    }

    #[test]
    fn type_changes_and_empty_containers_are_single_entries() {
        let before = json!({"price": "disabled", "tags": []});
        let after = json!({"price": {"price": 5}, "links": {}, "tags": [1]});
        assert_eq!(
            diff_inputs(Some(&before), Some(&after)),
            vec![
                change("links", None, Some(json!({}))),
                change("price", Some(json!("disabled")), Some(json!({"price": 5}))),
                change("tags[0]", None, Some(json!(1))),
            ]
        );
    }

    #[test]
    fn a_whole_missing_side_lists_every_leaf() {
        let inputs = json!({"name": "A", "icon": {"hash": "h"}});
        assert_eq!(
            diff_inputs(None, Some(&inputs)),
            vec![
                change("icon.hash", None, Some(json!("h"))),
                change("name", None, Some(json!("A"))),
            ]
        );
        assert_eq!(
            diff_inputs(Some(&inputs), None),
            vec![
                change("icon.hash", Some(json!("h")), None),
                change("name", Some(json!("A")), None),
            ]
        );
        assert!(diff_inputs(Some(&inputs), Some(&inputs)).is_empty());
    }

    #[test]
    fn diff_is_empty_exactly_when_values_are_equal() {
        let samples = [
            json!({}),
            json!({"a": {}}),
            json!({"a": []}),
            json!({"a": null}),
            json!({"a": [1, {"b": 2}]}),
            json!({"a": [1, {"b": 2.0}]}),
            json!("scalar"),
        ];
        for a in &samples {
            for b in &samples {
                assert_eq!(
                    diff_inputs(Some(a), Some(b)).is_empty(),
                    values_equal(a, b),
                    "{a} vs {b}"
                );
            }
        }
    }
}
