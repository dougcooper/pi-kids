pub const DEFAULT_PROFILE: &str = "roblox";
pub const BUILTIN_PROFILES: &[&str] = &["roblox", "sandbox"];

pub const PROFILE_ROBLOX_TOML: &str = include_str!("../assets/profiles/roblox.toml");
pub const PROFILE_SANDBOX_TOML: &str = include_str!("../assets/profiles/sandbox.toml");

pub const PROMPT_ROBLOX_MD: &str = include_str!("../assets/prompts/roblox.md");
pub const PROMPT_GENERAL_MD: &str = include_str!("../assets/prompts/general.md");

pub const KIDS_GUARD_TS_TEMPLATE: &str = include_str!("../assets/kids-guard.ts");
pub const KIDS_THEME_JSON: &str = include_str!("../assets/pi-kids.json");

pub fn builtin_profile_toml(name: &str) -> Option<&'static str> {
    match name {
        "roblox" => Some(PROFILE_ROBLOX_TOML),
        "sandbox" => Some(PROFILE_SANDBOX_TOML),
        _ => None,
    }
}

pub fn builtin_prompt(preset: &str) -> &'static str {
    match preset {
        "roblox" => PROMPT_ROBLOX_MD,
        _ => PROMPT_GENERAL_MD,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn embedded_theme_has_no_unresolved_variable_references() {
        let theme: Value = serde_json::from_str(KIDS_THEME_JSON).expect("valid JSON");
        let vars = theme["vars"].as_object().expect("vars object");

        for section in ["colors", "export"] {
            if let Some(map) = theme.get(section).and_then(Value::as_object) {
                for (token, val) in map {
                    if let Some(s) = val.as_str() {
                        let is_literal = s.is_empty()
                            || s.starts_with('#')
                            || s.starts_with("okhsl(")
                            || s.starts_with("oklch(");
                        if !is_literal {
                            assert!(
                                vars.contains_key(s),
                                "theme {section}.{token} references undefined var '{s}'"
                            );
                        }
                    }
                }
            }
        }
    }
}
