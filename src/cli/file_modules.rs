use std::{fs, path::Path};

use baby_js::module::{ModuleContents, ModuleError, ModulePhase, ModuleRequest, ModuleSource};
use url::{ParseError, Url};

pub(super) fn file_url(path: &Path) -> Result<String, String> {
    path_to_url(path).map(String::from)
}

pub(super) fn load(
    referrer: Option<&str>,
    request: &ModuleRequest,
) -> Result<ModuleSource, ModuleError> {
    let load_error = |message| ModuleError::Load {
        module: referrer.unwrap_or("<script>").to_owned(),
        message,
    };
    let specifier = String::from_utf16(&request.specifier)
        .map_err(|_| load_error("module specifier contains an unpaired surrogate".into()))?;
    if request.phase == ModulePhase::Source {
        return Err(load_error(
            "file modules do not support source imports".into(),
        ));
    }
    let json = match request.attributes.as_slice() {
        [] => false,
        [(key, value)]
            if key.iter().copied().eq("type".encode_utf16())
                && value.iter().copied().eq("json".encode_utf16()) =>
        {
            true
        }
        _ => {
            return Err(load_error(
                "unsupported file module import attributes".into(),
            ));
        }
    };
    let resolved = resolve_url(referrer, &specifier).map_err(load_error)?;
    let path = resolved
        .to_file_path()
        .map_err(|_| load_error(format!("file URL has no local path: {resolved}")))?;
    let real_path = fs::canonicalize(&path)
        .map_err(|error| load_error(format!("{}: {error}", path.display())))?;
    let extension = real_path
        .extension()
        .and_then(|extension| extension.to_str());
    let contents: fn(String) -> ModuleContents = match (extension, json) {
        (Some("js" | "mjs"), false) => ModuleContents::JavaScript,
        (Some("json"), true) => ModuleContents::Json,
        (Some("json"), false) => {
            return Err(load_error(
                "JSON modules require `with { type: \"json\" }`".into(),
            ));
        }
        (_, true) => return Err(load_error("type `json` requires a .json module".into())),
        _ => {
            return Err(load_error(format!(
                "unsupported module file: {}",
                real_path.display()
            )));
        }
    };
    let source = fs::read_to_string(&real_path)
        .map_err(|error| load_error(format!("{}: {error}", real_path.display())))?;
    let mut identity = path_to_url(&real_path).map_err(load_error)?;
    identity.set_query(resolved.query());
    identity.set_fragment(resolved.fragment());
    let source = source
        .strip_prefix('\u{feff}')
        .map(str::to_owned)
        .unwrap_or(source);
    Ok(ModuleSource {
        id: identity.into(),
        contents: contents(source),
    })
}

fn resolve_url(referrer: Option<&str>, specifier: &str) -> Result<Url, String> {
    let url = match Url::parse(specifier) {
        Ok(url) if url.scheme() == "file" => match referrer {
            Some(referrer) => join_url(referrer, specifier)?,
            None => url,
        },
        Ok(url) => return Err(format!("unsupported module URL scheme {:?}", url.scheme())),
        Err(ParseError::RelativeUrlWithoutBase) if specifier.starts_with('/') => {
            join_url(referrer.unwrap_or("file:///"), specifier)?
        }
        Err(ParseError::RelativeUrlWithoutBase)
            if matches!(specifier, "." | "..")
                || specifier.starts_with("./")
                || specifier.starts_with("../") =>
        {
            let referrer = referrer.ok_or("a relative import requires a file URL referrer")?;
            join_url(referrer, specifier)?
        }
        Err(ParseError::RelativeUrlWithoutBase) => {
            return Err(format!("unsupported bare module specifier {specifier:?}"));
        }
        Err(error) => return Err(format!("invalid module specifier {specifier:?}: {error}")),
    };
    if url.host_str().is_some() {
        return Err(format!("non-local file URL is unsupported: {url}"));
    }
    let path = url.path().as_bytes();
    for (index, byte) in path.iter().enumerate() {
        if *byte != b'%' {
            continue;
        }
        let Some(escape) = path.get(index + 1..index + 3) else {
            return Err(format!("invalid percent escape in file URL: {url}"));
        };
        if !escape.iter().all(u8::is_ascii_hexdigit) {
            return Err(format!("invalid percent escape in file URL: {url}"));
        }
        if escape.eq_ignore_ascii_case(b"2f") || escape.eq_ignore_ascii_case(b"5c") {
            return Err(format!("encoded path separator in file URL: {url}"));
        }
    }
    Ok(url)
}

fn join_url(referrer: &str, specifier: &str) -> Result<Url, String> {
    let base = Url::parse(referrer).map_err(|error| format!("invalid module referrer: {error}"))?;
    if base.scheme() != "file" || base.host_str().is_some() {
        return Err(format!("module referrer is not a local file URL: {base}"));
    }
    base.join(specifier)
        .map_err(|error| format!("invalid module specifier {specifier:?}: {error}"))
}

fn path_to_url(path: &Path) -> Result<Url, String> {
    Url::from_file_path(path)
        .map_err(|()| format!("cannot convert {} to an absolute file URL", path.display()))
}
