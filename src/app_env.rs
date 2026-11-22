//! App-level environment policy, distinct from the historical v2 infrastructure fixture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidDeclaration(usize),
    Duplicate(usize),
    Forbidden(String),
    MissingAppUrl,
}
/// Ordinary downstream apps receive only their own APP_URL, never database credentials.
pub const fn app_env_example() -> &'static str {
    "APP_URL=\n"
}
pub fn validate_app_env(source: &str) -> Result<(), Vec<Error>> {
    let mut errors = Vec::new();
    let mut seen = false;
    for (index, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let declaration = line.strip_prefix("export ").unwrap_or(line);
        match declaration.split_once('=') {
            None => errors.push(Error::InvalidDeclaration(index + 1)),
            Some((name, _)) => {
                if name.trim() != "APP_URL" {
                    errors.push(Error::Forbidden(name.trim().into()));
                } else if seen {
                    errors.push(Error::Duplicate(index + 1));
                } else {
                    seen = true;
                }
            }
        }
    }
    if !seen {
        errors.push(Error::MissingAppUrl);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
