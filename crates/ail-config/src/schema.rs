use serde_json::{Map, Value};

const TYPES: [&str; 7] = [
    "object", "array", "string", "number", "integer", "boolean", "null",
];
const ANNOTATIONS: [&str; 3] = ["title", "description", "default"];

fn at(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn types_of(schema: &Map<String, Value>, path: &str) -> Result<Vec<String>, String> {
    let list = match schema.get("type") {
        None => return Ok(Vec::new()),
        Some(Value::String(name)) => vec![name.clone()],
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                name.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{} lists a non-string type", at(path, "type")))
            })
            .collect::<Result<_, _>>()?,
        Some(other) => return Err(format!("{} must be a string or list, not {other}", at(path, "type"))),
    };
    for name in &list {
        if !TYPES.contains(&name.as_str()) {
            return Err(format!("{} names unknown type {name:?}", at(path, "type")));
        }
    }
    Ok(list)
}

fn count(schema: &Map<String, Value>, key: &str, path: &str) -> Result<(), String> {
    match schema.get(key) {
        None => Ok(()),
        Some(value) if value.as_u64().is_some() => Ok(()),
        Some(other) => Err(format!("{} must be a non-negative whole number, not {other}", at(path, key))),
    }
}

pub(crate) fn check(schema: &Value, path: &str) -> Result<(), String> {
    let Value::Object(map) = schema else {
        return Err(format!("{} must be a mapping", if path.is_empty() { "input_schema" } else { path }));
    };
    types_of(map, path)?;
    for (key, value) in map {
        match key.as_str() {
            "type" => {}
            "properties" => {
                let Value::Object(properties) = value else {
                    return Err(format!("{} must be a mapping", at(path, key)));
                };
                for (name, property) in properties {
                    check(property, &at(&at(path, key), name))?;
                }
            }
            "required" => {
                let ok = value
                    .as_array()
                    .is_some_and(|names| names.iter().all(Value::is_string));
                if !ok {
                    return Err(format!("{} must be a list of property names", at(path, key)));
                }
            }
            "additionalProperties" => match value {
                Value::Bool(_) => {}
                other => check(other, &at(path, key))?,
            },
            "items" => check(value, &at(path, key))?,
            "enum" => {
                if !value.as_array().is_some_and(|items| !items.is_empty()) {
                    return Err(format!("{} must be a non-empty list", at(path, key)));
                }
            }
            "const" => {}
            "minimum" | "maximum" => {
                if !value.is_number() {
                    return Err(format!("{} must be a number", at(path, key)));
                }
            }
            "minLength" | "maxLength" | "minItems" | "maxItems" => count(map, key, path)?,
            other if ANNOTATIONS.contains(&other) => {}
            other => {
                return Err(format!(
                    "{} is not a supported keyword (type, properties, required, additionalProperties, items, enum, const, minimum, maximum, minLength, maxLength, minItems, maxItems, title, description, default)",
                    at(path, other)
                ));
            }
        }
    }
    Ok(())
}

fn type_matches(name: &str, value: &Value) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn label(path: &str) -> &str {
    if path.is_empty() { "the input" } else { path }
}

fn bound(schema: &Map<String, Value>, key: &str) -> Option<u64> {
    schema.get(key).and_then(Value::as_u64)
}

pub(crate) fn validate(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let Value::Object(schema) = schema else {
        return Err(format!("the schema at {} is not a mapping", label(path)));
    };
    let types = types_of(schema, path)?;
    if !types.is_empty() && !types.iter().any(|name| type_matches(name, value)) {
        return Err(format!("{} must be {}, not {value}", label(path), types.join(" or ")));
    }
    if let Some(Value::Array(options)) = schema.get("enum")
        && !options.contains(value)
    {
        return Err(format!("{} must be one of {}", label(path), Value::Array(options.clone())));
    }
    if let Some(expected) = schema.get("const")
        && expected != value
    {
        return Err(format!("{} must equal {expected}", label(path)));
    }
    if let Some(n) = value.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
            && n < min
        {
            return Err(format!("{} must be at least {min}", label(path)));
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
            && n > max
        {
            return Err(format!("{} must be at most {max}", label(path)));
        }
    }
    if let Some(text) = value.as_str() {
        let len = text.chars().count() as u64;
        if bound(schema, "minLength").is_some_and(|min| len < min) {
            return Err(format!("{} is shorter than minLength", label(path)));
        }
        if bound(schema, "maxLength").is_some_and(|max| len > max) {
            return Err(format!("{} is longer than maxLength", label(path)));
        }
    }
    if let Some(items) = value.as_array() {
        let len = items.len() as u64;
        if bound(schema, "minItems").is_some_and(|min| len < min) {
            return Err(format!("{} has fewer items than minItems", label(path)));
        }
        if bound(schema, "maxItems").is_some_and(|max| len > max) {
            return Err(format!("{} has more items than maxItems", label(path)));
        }
        if let Some(item_schema) = schema.get("items") {
            for (i, item) in items.iter().enumerate() {
                validate(item_schema, item, &format!("{path}[{i}]"))?;
            }
        }
    }
    if let Some(object) = value.as_object() {
        let empty = Map::new();
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        if let Some(Value::Array(required)) = schema.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err(format!("{} is required", at(path, name)));
                }
            }
        }
        for (name, item) in object {
            match (properties.get(name), schema.get("additionalProperties")) {
                (Some(property), _) => validate(property, item, &at(path, name))?,
                (None, Some(Value::Bool(false))) => {
                    return Err(format!("{} is not an allowed property", at(path, name)));
                }
                (None, Some(extra @ Value::Object(_))) => validate(extra, item, &at(path, name))?,
                (None, _) => {}
            }
        }
    }
    Ok(())
}
