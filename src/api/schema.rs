//! `schema/api/<name>.{request,response}.json`, generated from the Rust types (§5.5). The test below keeps the
//! committed files current; `PLAYTRACE_WRITE_API_SCHEMA=1 cargo test api::schema` rewrites them.

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn committed_api_schema_is_current() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/api");
        let write = std::env::var_os("PLAYTRACE_WRITE_API_SCHEMA").is_some();
        let mut want = vec![];
        for (name, schema) in super::super::schemas() {
            let file = format!("{name}.json");
            let text = serde_json::to_string_pretty(&schema).unwrap() + "\n";
            if write {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(&file), &text).unwrap();
            }
            assert_eq!(
                std::fs::read_to_string(dir.join(&file)).ok().as_deref(),
                Some(text.as_str()),
                "schema/api/{file} is stale: PLAYTRACE_WRITE_API_SCHEMA=1 cargo test api::schema"
            );
            want.push(file);
        }
        let mut have: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        have.sort();
        want.sort();
        assert_eq!(have, want, "schema/api/ holds files no resource generates");
    }
}
