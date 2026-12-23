//! Sound request validation, file admission and the built-in sound cache.

use super::{
    ActionError, CapabilityRequest, Fade, JsonPointer, Mode, Mutex, Path, PathBuf, Play,
    PoisonError, PreviewParams, Reason, RpcError, StoreError, Value, publish_recovery_copy,
    read_regular_file, replace_regular_file,
};

const MAX_SOUND_BYTES: u64 = 1 << 30;

pub(super) const MAX_CACHED_SOUND_BYTES: u64 = 512 * 1024;
const SUFFIXES: [&str; 8] = ["wav", "flac", "ogg", "oga", "opus", "mp3", "aiff", "aif"];
static CACHE_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn parse(request: &CapabilityRequest, cache_dir: &Path) -> Result<Play, ActionError> {
    let text = |name| {
        request
            .arguments
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| failure("Invalid soundboard request"))
    };
    let file = match (
        request.arguments.get("file"),
        request.arguments.get("sound"),
    ) {
        (Some(file), None) => admit_file(PathBuf::from(
            file.as_str()
                .ok_or_else(|| failure("Invalid soundboard request"))?,
        ))?,
        (None, Some(sound)) => cached_builtin(
            cache_dir,
            sound
                .as_str()
                .ok_or_else(|| failure("Invalid soundboard request"))?,
        )?,
        _ => return Err(failure("Sound request needs either file or sound")),
    };
    let key = text("key")?;
    if key.is_empty() || key.chars().count() > 256 || key.chars().any(char::is_control) {
        return Err(failure("Invalid soundboard slot"));
    }
    let channel = text("channel")?;
    if channel.is_empty()
        || channel.len() > 64
        || !channel
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(failure("Invalid Input Channel"));
    }
    let volume = request
        .arguments
        .get("volume")
        .map_or(Some(0.8), Value::as_f64)
        .filter(|value| (0.0..=1.0).contains(value))
        .ok_or_else(|| failure("Volume must be between 0 and 1"))?;
    let mode = match request
        .arguments
        .get("mode")
        .map_or(Some("play-overlap"), Value::as_str)
        .ok_or_else(|| failure("Unknown play mode"))?
    {
        "play-stop" => Mode::Stop,
        "play-overlap" => Mode::Overlap,
        "play-restart" => Mode::Restart,
        "loop-stop" => Mode::Loop,
        _ => return Err(failure("Unknown play mode")),
    };
    let fade = match request
        .arguments
        .get("fade")
        .map_or(Some("none"), Value::as_str)
        .ok_or_else(|| failure("Unknown fade"))?
    {
        "none" => Fade::None,
        "in" => Fade::In,
        "out" => Fade::Out,
        "in-out" => Fade::InOut,
        _ => return Err(failure("Unknown fade")),
    };
    let fade_seconds = request
        .arguments
        .get("fadeSeconds")
        .map_or(Some(1), Value::as_u64)
        .and_then(|value| u8::try_from(value).ok())
        .filter(|value| (1..=5).contains(value))
        .ok_or_else(|| failure("Fade length must be 1 to 5 seconds"))?;
    Ok(Play {
        key: key.to_owned(),
        file,
        channel: channel.to_owned(),
        volume,
        mode,
        fade,
        fade_seconds,
    })
}

pub(crate) fn admit_preview(params: PreviewParams, cache_dir: &Path) -> Result<PathBuf, RpcError> {
    match params {
        PreviewParams::Sound(params) => {
            let id = params.sound.as_str();
            if myxstream_sounds::find(id).is_none_or(|sound| !sound.picker_visible) {
                return Err(RpcError::invalid_params(
                    &JsonPointer::root().key("sound"),
                    Reason::UnknownValue,
                ));
            }
            cached_builtin(cache_dir, id).map_err(|_| RpcError::internal())
        }
        PreviewParams::File(params) => {
            admit_file(PathBuf::from(params.file.as_str())).map_err(|_| {
                RpcError::invalid_params(&JsonPointer::root().key("file"), Reason::BadFormat)
            })
        }
    }
}

fn admit_file(file: PathBuf) -> Result<PathBuf, ActionError> {
    if !file.is_absolute() {
        return Err(failure("Sound file path must be absolute"));
    }
    let suffix = file
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    if !suffix
        .as_deref()
        .is_some_and(|value| SUFFIXES.contains(&value))
    {
        return Err(failure("Unsupported sound file type"));
    }
    let metadata = std::fs::metadata(&file).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            failure("Sound file not found")
        } else {
            failure("Sound file cannot be read")
        }
    })?;
    if !metadata.is_file() {
        return Err(failure("Sound file is not a regular file"));
    }
    if metadata.len() > MAX_SOUND_BYTES {
        return Err(failure("Sound file is larger than 1 GiB"));
    }
    Ok(file)
}

fn cached_builtin(cache_root: &Path, id: &str) -> Result<PathBuf, ActionError> {
    if myxstream_sounds::find(id).is_none() {
        return Err(failure(format!("Unknown built-in sound: {id}")));
    }
    let _guard = CACHE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let directory = cache_root.join("sounds");
    let path = directory.join(format!("{id}-v{}.wav", myxstream_sounds::ASSET_VERSION));
    let bytes =
        myxstream_sounds::wav(id).map_err(|_| failure("Built-in sound asset is unavailable"))?;
    let trusted_base = cache_root
        .parent()
        .ok_or_else(|| failure("Built-in sound cache is unavailable"))?;
    let cached = match read_regular_file(trusted_base, &path, MAX_CACHED_SOUND_BYTES) {
        Ok(cached) => cached,
        Err(StoreError::TooLarge) => {
            replace_regular_file(trusted_base, &path, bytes, MAX_CACHED_SOUND_BYTES)
                .map_err(|_| failure("Built-in sound cache is unavailable"))?;
            return Ok(path);
        }
        Err(_) => return Err(failure("Built-in sound cache is unavailable")),
    };
    match cached {
        Some(cached) if cached == bytes => return Ok(path),
        Some(_) => replace_regular_file(trusted_base, &path, bytes, MAX_CACHED_SOUND_BYTES),
        None => publish_recovery_copy(trusted_base, &path, bytes, MAX_CACHED_SOUND_BYTES),
    }
    .map_err(|_| failure("Built-in sound cache is unavailable"))?;
    Ok(path)
}

pub(super) fn failure(message: impl Into<String>) -> ActionError {
    ActionError::Capability {
        capability: "sound",
        message: message.into(),
    }
}
