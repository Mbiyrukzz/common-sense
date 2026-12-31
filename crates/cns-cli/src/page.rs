//! Makes a page out of a program for a browser. The program and its libraries are in one file, as text. So the page loads nothing,
//! and it also works if somebody opens it from the disk.

use cns_system::to_base64;

use crate::app::{ICON, escaped};

/// The page, with the names of what is missing in it. What the program calls there is in `page.rs` in `cns-runtime`.
const PAGE: &str = include_str!("page.html");

/// What an app has besides. It can be on a TV, where people sit far away, or on the start screen of a phone, without anything of
/// the browser around it.
const FOR_APP: &str = r##"<meta name="theme-color" content="#000000">
<meta name="mobile-web-app-capable" content="yes">
<meta name="apple-mobile-web-app-capable" content="yes">
<link rel="icon" href="{icon}">
<link rel="apple-touch-icon" href="{icon}">
<style>
    body { display: flex; flex-direction: column; justify-content: center; align-items: center; min-height: 100vh; background: #000; color: #dcdee4; }
    pre, button { font-size: calc(12px + 1vw); }
    .wrong { color: #ff9a90; }
    button { padding: 0.6em 1.4em; border: 2px solid #5b6275; border-radius: 0.5em; background: #2b2f3a; color: #fff; }
</style>
"##;

/// A library in JavaScript.
pub struct Script {
    /// The file, such as `SDL3.js`.
    pub name: String,
    pub code: String,
}

impl Script {
    /// The function in it that gives all others. It is called like the file, but not each character can be in such a name.
    pub fn function(&self) -> String {
        let name = self.name.strip_suffix(".js").unwrap_or(&self.name);
        let is_allowed = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let name = name.replace(|c| !is_allowed(c), "_");
        match name.starts_with(|c: char| c.is_ascii_digit()) {
            true => format!("_{name}"),
            false => name,
        }
    }
}

/// `title` is what the browser shows as the name of the page.
pub fn with(program: &[u8], title: &str, is_app: bool, scripts: &[Script]) -> String {
    let head = if is_app { FOR_APP } else { "" };
    let code = scripts.iter().map(|script| {
        // This would be the end of the script for the browser, although it can only be in a text or a comment.
        let code = script.code.replace("</script", "<\\/script");
        format!("<script>\n{}\n</script>\n", code.trim_end())
    });
    let names = scripts.iter().map(|script| {
        let name = serde_json::Value::from(script.name.as_str());
        format!("{name}: \"{}\"", script.function())
    });
    let names = names.collect::<Vec<_>>().join(", ");
    // In their order there. So nobody looks for them in what was put in before.
    let parts = [
        ("{title}", escaped(title)),
        ("{head}", head.replace("{icon}", ICON)),
        ("{scripts}", code.collect()),
        ("{is_app}", is_app.to_string()),
        ("{libraries}", format!("{{{names}}}")),
        ("{program}", to_base64(program)),
    ];
    let (mut page, mut rest) = (String::new(), PAGE);
    for (name, part) in parts {
        let (before, after) = rest.split_once(name).expect("the page has all of them");
        page += before;
        page += &part;
        rest = after;
    }
    page + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_in_its_place() {
        let script = |name: &str, code: &str| Script {
            name: name.to_string(),
            code: code.to_string(),
        };
        let scripts = [
            script(
                "SDL3.js",
                "function SDL3() { return \"{program} </script>\" }\n",
            ),
            script("7-zip.js", "function _7_zip() {}"),
        ];
        let page = with(b"program", "<A> & \"b\"", false, &scripts);
        for part in [
            "<title>&lt;A&gt; &amp; &quot;b&quot;</title>",
            "</style>\n<body>",
            "<script>\nfunction SDL3() { return \"{program} <\\/script>\" }\n</script>\n<script>\nfunction _7_zip() {}\n</script>\n<script>\n// Made",
            "var IS_APP = false;",
            "var LIBRARIES = {\"SDL3.js\": \"SDL3\", \"7-zip.js\": \"_7_zip\"};",
            "atob(\"cHJvZ3JhbQ==\")",
        ] {
            assert!(page.contains(part), "{part}: {page}");
        }
        let app = with(b"program", "A", true, &[]);
        assert!(app.contains("<link rel=\"icon\" href=\"icon.png\">"));
        assert!(app.contains("var IS_APP = true;") && app.contains("var LIBRARIES = {};"));
    }
}
