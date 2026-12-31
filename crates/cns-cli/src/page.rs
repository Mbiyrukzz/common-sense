//! Makes a page out of a program for a browser. All of it is in one file, as text. So the page loads nothing, and it also works
//! if somebody opens it from the disk.

use cns_system::to_base64;

/// The page, with the names of what is missing in it. What the program calls there is in `page.rs` in `cns-runtime`.
const PAGE: &str = include_str!("page.html");

/// `title` is what the browser shows as the name of the page.
pub fn with(program: &[u8], title: &str) -> String {
    let title = title.replace('&', "&amp;").replace('<', "&lt;");
    let page = PAGE.replace("{program}", &to_base64(program));
    page.replace("{title}", &title)
}
