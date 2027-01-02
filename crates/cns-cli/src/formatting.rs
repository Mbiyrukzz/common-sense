//! `cns fmt`: makes files look the way all files look.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cns_syntax::format::{Unformatted, format};
use cns_syntax::{Diagnostic, Sources, Text};

use crate::paths::whole;
use crate::{Failure, reject};

/// Formats all of these files. With `only_check`, it only says which ones would change.
pub fn run(files: Vec<Text>, only_check: bool) -> Result<(), Failure> {
    let mut result = Ok(());
    let mut changes = 0;
    for (name, text) in files {
        let formatted = match format(&text, false) {
            Ok(formatted) => formatted,
            Err(Unformatted::Wrong(diags)) => {
                result = Err(show_mistakes(name, text, &diags));
                continue;
            }
            Err(Unformatted::Changed) => {
                return Err(Failure::Other(format!(
                    "{name} stays as it is, because it would become another program; \
                     this is a mistake in cns"
                )));
            }
        };
        if formatted == text {
            continue;
        }
        changes += 1;
        if only_check {
            println!("{name} is not formatted");
        } else {
            let path = Path::new(&name);
            replace(path, &formatted).map_err(|e| format!("cannot write {name}: {e}"))?;
            println!("formatted {name}");
        }
    }
    if changes == 0 && result.is_ok() {
        println!("nothing to do");
    }
    match only_check && changes > 0 {
        true => Err(Failure::Rejected),
        false => result,
    }
}

fn show_mistakes(name: String, text: String, diags: &[Diagnostic]) -> Failure {
    let mut sources = Sources::default();
    sources.add(name, text);
    reject(diags, &sources)
}

/// Puts another text into a file. If something goes wrong in between, the old one is still there.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    // What a link leads to is replaced, and not the link.
    let path = whole(path)?;
    // With a number, so that nothing is in the way if this was killed once.
    let mut new = path.clone().into_os_string();
    new.push(format!(".{}.new", std::process::id()));
    let new = PathBuf::from(new);
    let mut file = File::create_new(&new)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.set_permissions(fs::metadata(&path)?.permissions()))
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&new, &path));
    written.inspect_err(|_| {
        // The first error says more than one about this.
        let _ = fs::remove_file(&new);
    })
}
