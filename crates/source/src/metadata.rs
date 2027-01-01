use sha2::{Digest, Sha256};
use store::SourceScript;

use crate::SourceError;

const MAX_NAME_CHARS: usize = 80;

/// 读取脚本开头 `/** ... */` 或 `/*! ... */` 中的 `@name` 等字段。
pub(crate) fn parse(script: String, import_url: Option<String>) -> Result<SourceScript, SourceError> {
    let header = header(&script).ok_or(SourceError::InvalidScript)?;
    let mut source = SourceScript { import_url, ..SourceScript::default() };
    for line in header.lines() {
        let line = line.trim_start();
        let Some(field) = line.strip_prefix('*').unwrap_or(line).trim_start().strip_prefix('@') else { continue };
        let Some((key, value)) = field.split_once(char::is_whitespace) else { continue };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let target = match key.to_ascii_lowercase().as_str() {
            "name" => &mut source.name,
            "description" => &mut source.description,
            "version" => &mut source.version,
            "author" => &mut source.author,
            "homepage" | "repository" => &mut source.homepage,
            _ => continue,
        };
        *target = value.to_owned();
    }
    if source.name.is_empty() || source.name.chars().count() > MAX_NAME_CHARS {
        return Err(SourceError::InvalidScript);
    }
    source.sha256 = Sha256::digest(&script).iter().map(|byte| format!("{byte:02x}")).collect();
    source.id = format!("source_{}", &source.sha256[..16]);
    source.script = script;
    Ok(source)
}

fn header(script: &str) -> Option<&str> {
    let start = [script.find("/**"), script.find("/*!")].into_iter().flatten().min()?;
    let body = &script[start + 3..];
    Some(&body[..body.find("*/")?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_header_and_makes_a_stable_id() {
        let script = "/**\n * @name 测试音源\n * @description 电视测试\n * @version 2.1.0\n * @author Muggles\n * @homepage https://example.com\n */\nlx.send()";
        let source = parse(script.to_owned(), None).unwrap();
        assert_eq!((&source.name[..], &source.version[..]), ("测试音源", "2.1.0"));
        assert_eq!((&source.author[..], &source.homepage[..]), ("Muggles", "https://example.com"));
        assert_eq!(source.id, format!("source_{}", &source.sha256[..16]));
        assert_eq!(parse(script.to_owned(), None).unwrap(), source);
    }

    #[test]
    fn accepts_a_license_style_header_after_other_code() {
        let source = parse("'use strict'\n/*!\n@NAME a  \n@repository r\n*/".to_owned(), None).unwrap();
        assert_eq!((&source.name[..], &source.homepage[..]), ("a", "r"));
    }

    #[test]
    fn rejects_scripts_without_a_usable_name() {
        for script in ["", "code()", "/** @version 1 */", "/** 没有结束", &format!("/** @name {} */", "长".repeat(81))]
        {
            assert!(matches!(parse(script.to_owned(), None), Err(SourceError::InvalidScript)), "{script}");
        }
    }
}
