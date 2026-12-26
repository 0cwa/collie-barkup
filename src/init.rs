//! Fail-closed, atomic, idempotent bootstrap for Collie Barkup configuration,
//! bearer token, data/state directories, and optional systemd user service.

use clap::Args;
#[cfg(unix)]
use serde_json::json;
use serde_json::Value;
#[cfg(unix)]
use std::collections::BTreeMap;
use std::{
    env, fs,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
};

const DEFAULT_BIND: &str = "127.0.0.1:18082";
#[cfg(unix)]
const MAX_TOKEN_FILE_BYTES: u64 = 4096;
#[cfg(unix)]
const MAX_ENV_FILE_BYTES: u64 = 64 * 1024;

#[derive(Args, Debug, Clone)]
pub struct InitArgs {
    /// Directory for token and env files (default: $XDG_CONFIG_HOME/collie-barkup or $HOME/.config/collie-barkup)
    #[arg(long, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,

    /// Directory for backup data (default: $XDG_DATA_HOME/collie-barkup or $HOME/.local/share/collie-barkup)
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Optional separate directory for private device/pairing state (defaults to --data-dir)
    #[arg(long, value_name = "DIR")]
    pub state_dir: Option<PathBuf>,

    /// HTTP listen address written to a newly created env file
    #[arg(long, value_name = "ADDR", default_value = DEFAULT_BIND)]
    pub bind: String,

    /// Write ~/.config/systemd/user/collie-barkup.service if absent
    #[arg(long)]
    pub systemd_user: bool,

    /// Reload systemd user daemon, enable/start the service, and verify live readiness
    #[arg(long, requires = "systemd_user")]
    pub enable: bool,
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemOutcome {
    Created,
    Kept,
}

#[cfg(unix)]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ParsedEnv {
    data: Option<String>,
    state_dir: Option<String>,
    bind: Option<String>,
    token_file: Option<String>,
    token: Option<String>,
}

#[cfg(unix)]
#[derive(Clone, PartialEq, Eq)]
struct ExpectedServiceConfig {
    data_dir: PathBuf,
    state_dir: PathBuf,
    bind: SocketAddr,
    token_file: Option<PathBuf>,
    inline_token: Option<String>,
}

#[cfg(unix)]
struct AdoptedConfig {
    data_dir: PathBuf,
    state_dir: PathBuf,
    reported_token_file: Option<PathBuf>,
    service: ExpectedServiceConfig,
}

pub async fn run(args: &InitArgs) -> Result<Value, String> {
    let bind_addr = parse_bind_addr(&args.bind)?;

    let config_dir = match args.config_dir.as_deref() {
        Some(dir) => resolve_and_validate_path(dir)?,
        None => default_config_dir()?,
    };
    let data_dir = match args.data_dir.as_deref() {
        Some(dir) => resolve_and_validate_path(dir)?,
        None => default_data_dir()?,
    };
    let (state_dir, state_is_distinct) = match args.state_dir.as_deref() {
        Some(dir) => {
            let resolved = resolve_and_validate_path(dir)?;
            let distinct = resolved != data_dir;
            (resolved, distinct)
        }
        None => (data_dir.clone(), false),
    };

    let token_file = config_dir.join("token");
    let env_file = config_dir.join("env");

    validate_path_chars(&config_dir)?;
    validate_path_chars(&data_dir)?;
    validate_path_chars(&state_dir)?;
    validate_path_chars(&token_file)?;
    validate_path_chars(&env_file)?;

    // Validate systemd unit inputs before touching the filesystem.
    let systemd_plan = if args.systemd_user {
        let systemd_dir = systemd_user_dir()?;
        validate_path_chars(&systemd_dir)?;
        let unit_path = systemd_dir.join("collie-barkup.service");
        validate_path_chars(&unit_path)?;
        let exe = env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|_| "invalid_path: failed to resolve current executable".to_string())?;
        validate_path_chars(&exe)?;
        let exe_str = exe
            .to_str()
            .ok_or_else(|| "invalid_path: executable path is not valid UTF-8".to_string())?;
        let env_str = env_file
            .to_str()
            .ok_or_else(|| "invalid_path: env file path is not valid UTF-8".to_string())?;
        let unit_content = render_systemd_user_unit(exe_str, env_str)?;
        Some((systemd_dir, unit_path, unit_content))
    } else {
        None
    };

    check_no_path_collisions(
        &config_dir,
        &data_dir,
        state_is_distinct.then_some(state_dir.as_path()),
        &token_file,
        &env_file,
        None,
        systemd_plan
            .as_ref()
            .map(|(d, p, _)| (d.as_path(), p.as_path())),
    )?;

    #[cfg(unix)]
    {
        run_unix(
            args,
            bind_addr,
            &config_dir,
            &data_dir,
            &state_dir,
            state_is_distinct,
            &token_file,
            &env_file,
            systemd_plan,
        )
        .await
    }

    #[cfg(not(unix))]
    {
        let _ = (
            args,
            bind_addr,
            &config_dir,
            &data_dir,
            &state_dir,
            state_is_distinct,
            &token_file,
            &env_file,
            systemd_plan,
        );
        Err("unsupported_platform: init is only supported on Unix systems".to_string())
    }
}

#[cfg(unix)]
fn push_unique_outcome(target: &mut Vec<&'static str>, other: &[&'static str], item: &'static str) {
    if !target.contains(&item) && !other.contains(&item) {
        target.push(item);
    }
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn adopt_existing_env(
    config_dir: &Path,
    config_dir_fd: &fs::File,
    default_token_file: &Path,
    env_file: &Path,
    systemd_user: bool,
    systemd_plan: Option<(&Path, &Path)>,
    created: &mut Vec<&'static str>,
    kept: &mut Vec<&'static str>,
) -> Result<AdoptedConfig, String> {
    let parsed = read_and_validate_existing_env(config_dir_fd, systemd_user)?;
    push_unique_outcome(kept, created, "env_file");

    let eff_data =
        resolve_and_validate_path(Path::new(parsed.data.as_deref().ok_or_else(|| {
            "invalid_configuration: existing env file must set BARKUP_DATA".to_string()
        })?))?;
    let (eff_state, eff_state_distinct) = match parsed.state_dir.as_deref() {
        Some(v) => {
            let resolved = resolve_and_validate_path(Path::new(v))?;
            let distinct = resolved != eff_data;
            (resolved, distinct)
        }
        None => (eff_data.clone(), false),
    };
    let eff_bind = match parsed.bind.as_deref() {
        Some(v) => parse_bind_addr(v)?,
        None => parse_bind_addr(DEFAULT_BIND)?,
    };
    let eff_token_file = match parsed.token_file.as_deref() {
        Some(v) => Some(resolve_and_validate_path(Path::new(v))?),
        None => None,
    };

    let extra_token = eff_token_file
        .as_deref()
        .filter(|p| *p != default_token_file);
    check_no_path_collisions(
        config_dir,
        &eff_data,
        eff_state_distinct.then_some(eff_state.as_path()),
        default_token_file,
        env_file,
        extra_token,
        systemd_plan,
    )?;

    let (_, data_outcome) = ensure_private_dir(&eff_data)?;
    match data_outcome {
        ItemOutcome::Created => push_unique_outcome(created, kept, "data_dir"),
        ItemOutcome::Kept => push_unique_outcome(kept, created, "data_dir"),
    }
    if eff_state_distinct {
        let (_, state_outcome) = ensure_private_dir(&eff_state)?;
        match state_outcome {
            ItemOutcome::Created => push_unique_outcome(created, kept, "state_dir"),
            ItemOutcome::Kept => push_unique_outcome(kept, created, "state_dir"),
        }
    }

    let reported_token = match eff_token_file {
        Some(ref tf) if tf == default_token_file => {
            match ensure_file_atomic_at(config_dir_fd, "token", 0o600, true, generate_token_bytes)?
            {
                ItemOutcome::Created => push_unique_outcome(created, kept, "token_file"),
                ItemOutcome::Kept => {
                    verify_token_file_at(config_dir_fd, "token")?;
                    push_unique_outcome(kept, created, "token_file");
                }
            }
            Some(default_token_file.to_path_buf())
        }
        Some(ref tf) => {
            verify_external_token_file(tf)?;
            push_unique_outcome(kept, created, "token_file");
            Some(tf.clone())
        }
        None => {
            if entry_exists_at(config_dir_fd, "token")? {
                verify_token_file_at(config_dir_fd, "token")?;
                push_unique_outcome(kept, created, "token_file");
                Some(default_token_file.to_path_buf())
            } else {
                None
            }
        }
    };

    Ok(AdoptedConfig {
        data_dir: eff_data.clone(),
        state_dir: eff_state.clone(),
        reported_token_file: reported_token,
        service: ExpectedServiceConfig {
            data_dir: eff_data,
            state_dir: eff_state,
            bind: eff_bind,
            token_file: eff_token_file,
            inline_token: parsed.token,
        },
    })
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn run_unix(
    args: &InitArgs,
    bind_addr: SocketAddr,
    config_dir: &Path,
    data_dir: &Path,
    state_dir: &Path,
    state_is_distinct: bool,
    default_token_file: &Path,
    env_file: &Path,
    systemd_plan: Option<(PathBuf, PathBuf, String)>,
) -> Result<Value, String> {
    let mut created: Vec<&'static str> = Vec::new();
    let mut kept: Vec<&'static str> = Vec::new();

    let (config_dir_fd, config_dir_outcome) = ensure_private_dir(config_dir)?;
    match config_dir_outcome {
        ItemOutcome::Created => created.push("config_dir"),
        ItemOutcome::Kept => kept.push("config_dir"),
    }

    let env_existed = entry_exists_at(&config_dir_fd, "env")?;
    let systemd_paths = systemd_plan
        .as_ref()
        .map(|(d, p, _)| (d.as_path(), p.as_path()));

    let adopted = if env_existed {
        adopt_existing_env(
            config_dir,
            &config_dir_fd,
            default_token_file,
            env_file,
            args.systemd_user,
            systemd_paths,
            &mut created,
            &mut kept,
        )?
    } else {
        let (_, data_outcome) = ensure_private_dir(data_dir)?;
        match data_outcome {
            ItemOutcome::Created => created.push("data_dir"),
            ItemOutcome::Kept => kept.push("data_dir"),
        }
        if state_is_distinct {
            let (_, state_outcome) = ensure_private_dir(state_dir)?;
            match state_outcome {
                ItemOutcome::Created => created.push("state_dir"),
                ItemOutcome::Kept => kept.push("state_dir"),
            }
        }

        match ensure_file_atomic_at(&config_dir_fd, "token", 0o600, true, generate_token_bytes)? {
            ItemOutcome::Created => created.push("token_file"),
            ItemOutcome::Kept => {
                verify_token_file_at(&config_dir_fd, "token")?;
                kept.push("token_file");
            }
        }

        let env_content = render_env_file(
            data_dir,
            state_is_distinct.then_some(state_dir),
            bind_addr,
            default_token_file,
        )?;
        match ensure_file_atomic_at(&config_dir_fd, "env", 0o600, true, || {
            env_content.into_bytes()
        })? {
            ItemOutcome::Created => {
                created.push("env_file");
                AdoptedConfig {
                    data_dir: data_dir.to_path_buf(),
                    state_dir: state_dir.to_path_buf(),
                    reported_token_file: Some(default_token_file.to_path_buf()),
                    service: ExpectedServiceConfig {
                        data_dir: data_dir.to_path_buf(),
                        state_dir: state_dir.to_path_buf(),
                        bind: bind_addr,
                        token_file: Some(default_token_file.to_path_buf()),
                        inline_token: None,
                    },
                }
            }
            ItemOutcome::Kept => {
                // Another process won the race to publish `env`; run the exact same
                // existing-env validation and directory/token checks fail-closed.
                adopt_existing_env(
                    config_dir,
                    &config_dir_fd,
                    default_token_file,
                    env_file,
                    args.systemd_user,
                    systemd_paths,
                    &mut created,
                    &mut kept,
                )?
            }
        }
    };

    let mut systemd_unit_out: Option<String> = None;
    let mut enabled = false;
    let mut ready = false;

    if let Some((systemd_dir, unit_path, unit_content)) = systemd_plan {
        let systemd_dir_fd = ensure_user_owned_non_writable_dir(&systemd_dir)?;
        let unit_name = file_name_str(&unit_path)?;
        let unit_outcome = ensure_file_atomic_at(&systemd_dir_fd, unit_name, 0o644, false, || {
            unit_content.into_bytes()
        })?;
        match unit_outcome {
            ItemOutcome::Created => created.push("systemd_unit"),
            ItemOutcome::Kept => kept.push("systemd_unit"),
        }
        systemd_unit_out = Some(unit_path.to_string_lossy().into_owned());

        if args.enable {
            enable_and_verify_systemd_user(&adopted.service).await?;
            enabled = true;
            ready = true;
        }
    }

    Ok(json!({
        "created": created,
        "kept": kept,
        "config_dir": config_dir.to_string_lossy(),
        "data_dir": adopted.data_dir.to_string_lossy(),
        "state_dir": adopted.state_dir.to_string_lossy(),
        "token_file": adopted.reported_token_file.map(|p| p.to_string_lossy().into_owned()),
        "env_file": env_file.to_string_lossy(),
        "systemd_unit": systemd_unit_out,
        "enabled": enabled,
        "ready": ready,
    }))
}

fn parse_bind_addr(value: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = value
        .parse()
        .map_err(|_| "invalid_bind: --bind must be a valid socket address".to_string())?;
    if addr.port() == 0 {
        return Err("invalid_bind: --bind port must be non-zero".to_string());
    }
    Ok(addr)
}

fn resolve_default_path(path: &Path) -> Result<PathBuf, String> {
    let resolved = resolve_and_validate_path(path)?;
    #[cfg(unix)]
    {
        canonicalize_root_symlink_prefix(&resolved)
    }
    #[cfg(not(unix))]
    {
        Ok(resolved)
    }
}

fn default_config_dir() -> Result<PathBuf, String> {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(xdg);
        if base.is_absolute() {
            return resolve_default_path(&base.join("collie-barkup"));
        }
    }
    let home = home_dir()?;
    resolve_default_path(&home.join(".config").join("collie-barkup"))
}

fn default_data_dir() -> Result<PathBuf, String> {
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(xdg);
        if base.is_absolute() {
            return resolve_default_path(&base.join("collie-barkup"));
        }
    }
    let home = home_dir()?;
    resolve_default_path(&home.join(".local").join("share").join("collie-barkup"))
}

fn systemd_user_dir() -> Result<PathBuf, String> {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(xdg);
        if base.is_absolute() {
            return resolve_default_path(&base.join("systemd").join("user"));
        }
    }
    let home = home_dir()?;
    resolve_default_path(&home.join(".config").join("systemd").join("user"))
}

fn home_dir() -> Result<PathBuf, String> {
    let home = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "invalid_path: HOME must be set to an absolute path".to_string())?;
    validate_path_chars(&home)?;
    Ok(home)
}

fn validate_path_chars(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("invalid_path: path must not be empty".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        if path.as_os_str().as_bytes().contains(&0) {
            return Err("invalid_path: path must not contain NUL bytes".to_string());
        }
    }
    let text = path
        .to_str()
        .ok_or_else(|| "invalid_path: path must be valid UTF-8".to_string())?;
    if text.is_empty() || text.chars().any(|c| c.is_control()) {
        return Err("invalid_path: path must not contain control characters".to_string());
    }
    Ok(())
}

fn resolve_and_validate_path(path: &Path) -> Result<PathBuf, String> {
    validate_path_chars(path)?;
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err("invalid_path: path must not contain '..'".to_string());
        }
    }
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = env::current_dir()
            .map_err(|_| "invalid_path: failed to determine current directory".to_string())?;
        validate_path_chars(&cwd)?;
        cwd.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                return Err("invalid_path: path must not contain '..'".to_string());
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    validate_path_chars(&normalized)?;
    if normalized.parent().is_none() || normalized.file_name().is_none() {
        return Err("invalid_path: path cannot be the filesystem root".to_string());
    }
    Ok(normalized)
}

fn normalize_through_existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path.to_path_buf();
    let mut tail = Vec::new();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }
    let mut base = fs::canonicalize(&cur).unwrap_or(cur);
    for comp in tail.into_iter().rev() {
        base.push(comp);
    }
    base
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn check_no_path_collisions(
    config_dir: &Path,
    data_dir: &Path,
    distinct_state_dir: Option<&Path>,
    token_file: &Path,
    env_file: &Path,
    extra_token_file: Option<&Path>,
    systemd: Option<(&Path, &Path)>,
) -> Result<(), String> {
    let norm_config = normalize_through_existing_ancestor(config_dir);
    let norm_data = normalize_through_existing_ancestor(data_dir);
    let norm_state = distinct_state_dir.map(normalize_through_existing_ancestor);
    let norm_token = normalize_through_existing_ancestor(token_file);
    let norm_env = normalize_through_existing_ancestor(env_file);
    let norm_extra_token = extra_token_file.map(normalize_through_existing_ancestor);
    let norm_systemd = systemd.map(|(sd, sp)| {
        (
            normalize_through_existing_ancestor(sd),
            normalize_through_existing_ancestor(sp),
        )
    });

    // Top-level directories must never be equal or ancestor/descendant of one another.
    let mut top_dirs: Vec<&Path> = vec![&norm_config, &norm_data];
    if let Some(ref s) = norm_state {
        top_dirs.push(s);
    }
    if let Some((ref sd, _)) = norm_systemd {
        top_dirs.push(sd);
    }
    for i in 0..top_dirs.len() {
        for j in (i + 1)..top_dirs.len() {
            if paths_overlap(top_dirs[i], top_dirs[j]) {
                return Err(
                    "invalid_configuration: configured directories must not overlap".to_string(),
                );
            }
        }
    }

    // All managed files must be distinct and non-overlapping.
    let mut files: Vec<&Path> = vec![&norm_token, &norm_env];
    if let Some(ref et) = norm_extra_token {
        files.push(et);
    }
    if let Some((_, ref sp)) = norm_systemd {
        files.push(sp);
    }
    for i in 0..files.len() {
        for j in (i + 1)..files.len() {
            if paths_overlap(files[i], files[j]) {
                return Err("invalid_configuration: configured file paths collide".to_string());
            }
        }
    }

    // No file may equal or be an ancestor of any managed directory.
    for f in &files {
        for d in &top_dirs {
            if *d == *f || d.starts_with(f) {
                return Err(
                    "invalid_configuration: file path collides with managed directory".to_string(),
                );
            }
        }
    }

    // Files inside config_dir must not fall under data_dir, state_dir, or systemd_dir.
    for cfg_file in [&norm_token, &norm_env] {
        for other_dir in top_dirs.iter().skip(1) {
            if paths_overlap(cfg_file, other_dir) {
                return Err(
                    "invalid_configuration: config file collides with another directory"
                        .to_string(),
                );
            }
        }
    }

    // systemd_unit must not overlap config_dir, data_dir, or state_dir.
    if let Some((_, ref sp)) = norm_systemd {
        for dir in [&norm_config, &norm_data]
            .into_iter()
            .chain(norm_state.as_ref())
        {
            if paths_overlap(sp, dir) {
                return Err(
                    "invalid_configuration: systemd unit path collides with managed directory"
                        .to_string(),
                );
            }
        }
    }

    Ok(())
}

#[cfg(unix)]
fn generate_token_bytes() -> Vec<u8> {
    use rand::RngCore;
    use std::fmt::Write as _;

    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let mut hex = String::with_capacity(65);
    for byte in raw {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex.push('\n');
    hex.into_bytes()
}

/// Format a value for a systemd `EnvironmentFile`.
///
/// Simple ASCII values without whitespace or shell/systemd metacharacters are written
/// unquoted so they also work with container `--env-file` loaders; all other valid
/// values are double-quoted with `\` and `"` escaped per `systemd.exec(5)`.
#[cfg(unix)]
fn format_env_value(value: &str) -> Result<String, String> {
    if value.is_empty() || value.chars().any(|c| c.is_control()) {
        return Err(
            "invalid_configuration: env value must not be empty or contain control chars"
                .to_string(),
        );
    }
    let needs_quotes = !value.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'+' | b'[' | b']')
    });
    if !needs_quotes {
        return Ok(value.to_string());
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    Ok(out)
}

#[cfg(unix)]
fn render_env_file(
    data_dir: &Path,
    distinct_state_dir: Option<&Path>,
    bind_addr: SocketAddr,
    token_file: &Path,
) -> Result<String, String> {
    let data_str = data_dir
        .to_str()
        .ok_or_else(|| "invalid_path: data_dir is not valid UTF-8".to_string())?;
    let token_str = token_file
        .to_str()
        .ok_or_else(|| "invalid_path: token_file is not valid UTF-8".to_string())?;
    let mut out = String::from("# Generated by `collie-barkup init`\n");
    out.push_str(&format!("BARKUP_DATA={}\n", format_env_value(data_str)?));
    if let Some(state) = distinct_state_dir {
        let state_str = state
            .to_str()
            .ok_or_else(|| "invalid_path: state_dir is not valid UTF-8".to_string())?;
        out.push_str(&format!(
            "BARKUP_STATE_DIR={}\n",
            format_env_value(state_str)?
        ));
    }
    out.push_str(&format!(
        "BARKUP_BIND={}\n",
        format_env_value(&bind_addr.to_string())?
    ));
    out.push_str(&format!(
        "BARKUP_TOKEN_FILE={}\n",
        format_env_value(token_str)?
    ));
    Ok(out)
}

/// Parse a systemd-compatible `EnvironmentFile` into a key-value map.
#[cfg(unix)]
fn parse_env_file(content: &str) -> Result<ParsedEnv, String> {
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let mut line = lines[i].trim_start_matches([' ', '\t']);
        i += 1;
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        // Handle line continuations for unquoted lines ending with an odd number of backslashes.
        let mut owned = line.to_string();
        while ends_with_unescaped_backslash(&owned) && i < lines.len() {
            owned.pop();
            owned.push_str(lines[i]);
            i += 1;
        }
        line = owned.as_str();

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err("invalid_configuration: malformed line in env file".to_string());
        };
        let key = raw_key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err("invalid_configuration: invalid variable name in env file".to_string());
        }
        let val = parse_env_value(raw_val)?;
        vars.insert(key.to_string(), val);
    }

    Ok(ParsedEnv {
        data: vars.remove("BARKUP_DATA"),
        state_dir: vars.remove("BARKUP_STATE_DIR"),
        bind: vars.remove("BARKUP_BIND"),
        token_file: vars.remove("BARKUP_TOKEN_FILE"),
        token: vars.remove("BARKUP_TOKEN"),
    })
}

#[cfg(unix)]
fn ends_with_unescaped_backslash(s: &str) -> bool {
    let trailing = s.bytes().rev().take_while(|&b| b == b'\\').count();
    trailing % 2 == 1
}

#[cfg(unix)]
fn parse_env_value(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim_matches([' ', '\t', '\r']);
    if let Some(rest) = trimmed.strip_prefix('"') {
        let inner = rest.strip_suffix('"').ok_or_else(|| {
            "invalid_configuration: unclosed double quote in env file".to_string()
        })?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some(escaped @ ('"' | '\\' | '`' | '$')) => out.push(escaped),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => {
                        return Err("invalid_configuration: trailing escape in quoted env value"
                            .to_string());
                    }
                }
            } else if ch == '"' {
                return Err(
                    "invalid_configuration: unescaped quote in double-quoted env value".to_string(),
                );
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if let Some(rest) = trimmed.strip_prefix('\'') {
        let inner = rest.strip_suffix('\'').ok_or_else(|| {
            "invalid_configuration: unclosed single quote in env file".to_string()
        })?;
        if inner.contains('\'') {
            return Err(
                "invalid_configuration: embedded single quote in single-quoted env value"
                    .to_string(),
            );
        }
        Ok(inner.to_string())
    } else {
        let mut out = String::with_capacity(trimmed.len());
        let mut chars = trimmed.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                } else {
                    return Err(
                        "invalid_configuration: trailing backslash in env value".to_string()
                    );
                }
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    }
}

/// Escape a double-quoted systemd value (`ExecStart=:` with no env expansion).
fn escape_systemd_quoted(value: &str) -> Result<String, String> {
    if value.is_empty() || value.chars().any(|c| c.is_control()) {
        return Err("invalid_path: systemd value contains control characters".to_string());
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    Ok(out)
}

/// Escape an absolute path for systemd's `EnvironmentFile=` directive.
///
/// Systemd expects `EnvironmentFile=` to start directly with `/` (surrounding quotes
/// are rejected as non-absolute), expands `%` specifiers (escaped via `%%`), does not
/// expand `$VAR`, and treats backslashes and glob metacharacters (`\`, `*`, `?`, `[`)
/// specially.
fn escape_systemd_env_file_path(value: &str) -> Result<String, String> {
    if !value.starts_with('/')
        || value.chars().any(|c| c.is_control())
        || value.contains(['\\', '*', '?', '['])
    {
        return Err("invalid_path: EnvironmentFile path is not safe for systemd".to_string());
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    Ok(out)
}

fn render_systemd_user_unit(exe_path: &str, env_path: &str) -> Result<String, String> {
    let escaped_exe = escape_systemd_quoted(exe_path)?;
    let escaped_env = escape_systemd_env_file_path(env_path)?;
    Ok(format!(
        "[Unit]\n\
         Description=Collie Barkup — standalone Signal V2 backup service\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         EnvironmentFile={escaped_env}\n\
         ExecStart=:\"{escaped_exe}\" serve\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         TimeoutStopSec=5\n\
         UMask=0077\n\
         NoNewPrivileges=yes\n\
         MemoryMax=512M\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

#[cfg(unix)]
fn file_name_str(path: &Path) -> Result<&str, String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains('/') && !n.contains('\0'))
        .ok_or_else(|| "invalid_path: missing or invalid file name".to_string())
}

#[cfg(unix)]
fn cstring_name(name: &str) -> Result<std::ffi::CString, String> {
    std::ffi::CString::new(name).map_err(|_| "invalid_path: NUL byte in path component".to_string())
}

#[cfg(unix)]
fn is_safe_parent_dir(meta: &fs::Metadata, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let mode = meta.mode();
    let owner_ok = meta.uid() == uid || meta.uid() == 0;
    #[allow(clippy::unnecessary_cast)]
    let sticky_bit = libc::S_ISVTX as u32;
    let protects_entries = (mode & 0o022) == 0 || (mode & sticky_bit) != 0;
    meta.is_dir() && owner_ok && protects_entries
}

#[cfg(unix)]
fn is_root_non_writable_dir(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.is_dir() && meta.uid() == 0 && (meta.mode() & 0o022) == 0
}

#[cfg(unix)]
fn open_root_dir_verified(uid: u32) -> Result<fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;

    let root_fd = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/")
        .map_err(|_| "unsafe_file: cannot open filesystem root".to_string())?;
    let meta = root_fd
        .metadata()
        .map_err(|_| "unsafe_file: cannot stat filesystem root".to_string())?;
    if !is_safe_parent_dir(&meta, uid) {
        return Err("unsafe_file: filesystem root has unsafe ownership or permissions".to_string());
    }
    Ok(root_fd)
}

#[cfg(unix)]
fn readlink_at(dir: &fs::File, c_name: &std::ffi::CString) -> Result<PathBuf, String> {
    use std::ffi::OsString;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;

    let mut buf = vec![0u8; 4096];
    let n = unsafe {
        libc::readlinkat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
        )
    };
    if n <= 0 || (n as usize) >= buf.len() {
        return Err("unsafe_file: failed to read symlink target".to_string());
    }
    buf.truncate(n as usize);
    let path = PathBuf::from(OsString::from_vec(buf));
    validate_path_chars(&path)?;
    Ok(path)
}

#[cfg(unix)]
fn expand_symlink_target(
    resolved_parent: &Path,
    target: &Path,
    remaining: &std::collections::VecDeque<std::ffi::OsString>,
) -> Result<PathBuf, String> {
    let mut rebuilt = if target.is_absolute() {
        PathBuf::from("/")
    } else {
        resolved_parent.to_path_buf()
    };
    for comp in target.components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                return Err("unsafe_file: symlink target must not contain '..'".to_string());
            }
            Component::Normal(name) => rebuilt.push(name),
            Component::Prefix(_) => {
                return Err("unsafe_file: invalid symlink target".to_string());
            }
        }
    }
    for rest in remaining {
        rebuilt.push(rest);
    }
    validate_path_chars(&rebuilt)?;
    if rebuilt.parent().is_none() || rebuilt.file_name().is_none() {
        return Err("invalid_path: path cannot be the filesystem root".to_string());
    }
    Ok(rebuilt)
}

/// Walk a default path from `/` component-by-component, validating every existing
/// ancestor directory and canonicalizing only root-owned symlinks inside a
/// root-owned non-writable prefix (for example `/home -> var/home` on Fedora Atomic).
#[cfg(unix)]
fn canonicalize_root_symlink_prefix(path: &Path) -> Result<PathBuf, String> {
    use std::collections::VecDeque;
    use std::os::fd::{AsRawFd, FromRawFd};

    const MAX_SYMLINK_HOPS: usize = 8;

    let uid = unsafe { libc::geteuid() };
    let mut current = path.to_path_buf();

    for hop in 0..=MAX_SYMLINK_HOPS {
        let mut remaining: VecDeque<std::ffi::OsString> = VecDeque::new();
        for component in current.components() {
            match component {
                Component::RootDir | Component::CurDir => {}
                Component::Normal(name) => remaining.push_back(name.to_os_string()),
                Component::ParentDir | Component::Prefix(_) => {
                    return Err("invalid_path: invalid path component".to_string());
                }
            }
        }

        let mut cur_fd = open_root_dir_verified(uid)?;
        let root_meta = cur_fd
            .metadata()
            .map_err(|_| "unsafe_file: cannot stat filesystem root".to_string())?;
        let mut in_root_prefix = is_root_non_writable_dir(&root_meta);
        let mut resolved = PathBuf::from("/");
        let mut restarted = false;

        while let Some(comp) = remaining.pop_front() {
            let comp_str = comp
                .to_str()
                .ok_or_else(|| "invalid_path: path must be valid UTF-8".to_string())?;
            let c_name = cstring_name(comp_str)?;
            let next_raw = unsafe {
                libc::openat(
                    cur_fd.as_raw_fd(),
                    c_name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if next_raw >= 0 {
                // SAFETY: next_raw was returned by openat and is owned by next_fd.
                let next_fd = unsafe { fs::File::from_raw_fd(next_raw) };
                let next_meta = next_fd
                    .metadata()
                    .map_err(|_| "unsafe_file: cannot stat ancestor directory".to_string())?;
                if !is_safe_parent_dir(&next_meta, uid) {
                    return Err(
                        "unsafe_file: parent directory has unsafe ownership or permissions"
                            .to_string(),
                    );
                }
                in_root_prefix = in_root_prefix && is_root_non_writable_dir(&next_meta);
                resolved.push(&comp);
                cur_fd = next_fd;
                continue;
            }

            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::NotFound {
                resolved.push(&comp);
                for rest in remaining {
                    resolved.push(rest);
                }
                validate_path_chars(&resolved)?;
                return Ok(resolved);
            }

            let mut stat_buf: libc::stat = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::fstatat(
                    cur_fd.as_raw_fd(),
                    c_name.as_ptr(),
                    &mut stat_buf,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            #[allow(clippy::unnecessary_cast)]
            let is_symlink =
                rc == 0 && (stat_buf.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFLNK as u32;
            if is_symlink {
                if !in_root_prefix || stat_buf.st_uid != 0 || remaining.is_empty() {
                    return Err("unsafe_file: symlink in path is not allowed".to_string());
                }
                if hop == MAX_SYMLINK_HOPS {
                    return Err(
                        "unsafe_file: too many symlinks while resolving default path".to_string(),
                    );
                }
                let target = readlink_at(&cur_fd, &c_name)?;
                current = expand_symlink_target(&resolved, &target, &remaining)?;
                restarted = true;
                break;
            }

            return Err(
                "unsafe_file: parent directory is missing, inaccessible, or not a directory"
                    .to_string(),
            );
        }

        if !restarted {
            validate_path_chars(&resolved)?;
            return Ok(resolved);
        }
    }

    Err("unsafe_file: too many symlinks while resolving default path".to_string())
}

/// Walk an existing directory path from `/` component-by-component using
/// `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` and validate ownership
/// and permissions at every ancestor component.
#[cfg(unix)]
fn open_safe_dir_from_root(dir: &Path) -> Result<fs::File, String> {
    use std::os::fd::{AsRawFd, FromRawFd};

    if !dir.is_absolute() {
        return Err("invalid_path: directory path must be absolute".to_string());
    }
    let uid = unsafe { libc::geteuid() };
    let mut cur_fd = open_root_dir_verified(uid)?;

    for component in dir.components() {
        let name = match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(n) => n
                .to_str()
                .ok_or_else(|| "invalid_path: path must be valid UTF-8".to_string())?,
            Component::ParentDir | Component::Prefix(_) => {
                return Err("invalid_path: invalid directory path component".to_string());
            }
        };
        let c_name = cstring_name(name)?;
        let next_raw = unsafe {
            libc::openat(
                cur_fd.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if next_raw < 0 {
            return Err(
                "unsafe_file: ancestor directory is missing, inaccessible, or a symlink"
                    .to_string(),
            );
        }
        // SAFETY: next_raw was returned by openat and is owned by next_fd.
        let next_fd = unsafe { fs::File::from_raw_fd(next_raw) };
        let next_meta = next_fd
            .metadata()
            .map_err(|_| "unsafe_file: cannot stat ancestor directory".to_string())?;
        if !is_safe_parent_dir(&next_meta, uid) {
            return Err(
                "unsafe_file: parent directory has unsafe ownership or permissions".to_string(),
            );
        }
        cur_fd = next_fd;
    }

    Ok(cur_fd)
}

/// Walk from `/` to `dir` component-by-component using `openat(..., O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`,
/// validating ownership and permissions at every ancestor component and creating missing
/// directories via anchored `mkdirat` + `openat(O_NOFOLLOW)`.
#[cfg(unix)]
fn open_or_create_safe_dir_chain(dir: &Path) -> Result<fs::File, String> {
    use std::os::fd::{AsRawFd, FromRawFd};

    if !dir.is_absolute() {
        return Err("invalid_path: directory path must be absolute".to_string());
    }
    let uid = unsafe { libc::geteuid() };
    let mut cur_fd = open_root_dir_verified(uid)?;

    for component in dir.components() {
        let name = match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(n) => n
                .to_str()
                .ok_or_else(|| "invalid_path: path must be valid UTF-8".to_string())?,
            Component::ParentDir | Component::Prefix(_) => {
                return Err("invalid_path: invalid directory path component".to_string());
            }
        };
        let c_name = cstring_name(name)?;
        let mut next_raw = unsafe {
            libc::openat(
                cur_fd.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if next_raw < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::NotFound {
                return Err(
                    "unsafe_file: parent directory is missing, inaccessible, or a symlink"
                        .to_string(),
                );
            }
            let rc = unsafe { libc::mkdirat(cur_fd.as_raw_fd(), c_name.as_ptr(), 0o755) };
            if rc != 0 {
                let mk_err = std::io::Error::last_os_error();
                if mk_err.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err("unsafe_file: failed to create parent directory".to_string());
                }
            }
            next_raw = unsafe {
                libc::openat(
                    cur_fd.as_raw_fd(),
                    c_name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if next_raw < 0 {
                return Err("unsafe_file: failed to open created parent directory".to_string());
            }
        }
        // SAFETY: next_raw was returned by openat and is owned by next_fd.
        let next_fd = unsafe { fs::File::from_raw_fd(next_raw) };
        let next_meta = next_fd
            .metadata()
            .map_err(|_| "unsafe_file: cannot stat parent directory".to_string())?;
        if !is_safe_parent_dir(&next_meta, uid) {
            return Err(
                "unsafe_file: parent directory has unsafe ownership or permissions".to_string(),
            );
        }
        cur_fd = next_fd;
    }

    Ok(cur_fd)
}

#[cfg(unix)]
fn ensure_private_dir(dir: &Path) -> Result<(fs::File, ItemOutcome), String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "invalid_path: directory has no parent".to_string())?;
    let leaf = file_name_str(dir)?;
    let c_leaf = cstring_name(leaf)?;
    let uid = unsafe { libc::geteuid() };

    let parent_fd = open_or_create_safe_dir_chain(parent)?;

    // Container compatibility: if the target already exists (e.g. /etc/collie-barkup or /data
    // inside a --read-only container), inspect and accept it without writing to its parent.
    if entry_exists_at(&parent_fd, leaf)? {
        let handle = open_verified_private_dir_at(&parent_fd, &c_leaf, uid)?;
        return Ok((handle, ItemOutcome::Kept));
    }

    let base_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();

    let (tmp_name, c_tmp) = {
        let mut chosen = None;
        for attempt in 0..8u128 {
            let candidate = format!(".collie-barkup-dir-{pid}-{}.tmp", base_nanos + attempt);
            let c_cand = cstring_name(&candidate)?;
            if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), c_cand.as_ptr(), 0o700) } == 0 {
                chosen = Some((candidate, c_cand));
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                return Err("unsafe_file: failed to create temporary directory".to_string());
            }
        }
        chosen.ok_or_else(|| "unsafe_file: could not allocate temporary directory".to_string())?
    };
    let _ = tmp_name;

    let tmp_fd = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_tmp.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if tmp_fd < 0 {
        let _ =
            unsafe { libc::unlinkat(parent_fd.as_raw_fd(), c_tmp.as_ptr(), libc::AT_REMOVEDIR) };
        return Err("unsafe_file: failed to open temporary directory".to_string());
    }
    // SAFETY: tmp_fd was returned by openat and is owned by tmp_handle.
    let tmp_handle = unsafe { fs::File::from_raw_fd(tmp_fd) };

    let prep = (|| -> Result<(), String> {
        let meta = tmp_handle
            .metadata()
            .map_err(|_| "unsafe_file: failed to stat temporary directory".to_string())?;
        if !meta.is_dir() || meta.uid() != uid {
            return Err("unsafe_file: temporary directory ownership mismatch".to_string());
        }
        // Strip any inherited setgid bit before publishing.
        if unsafe { libc::fchmod(tmp_handle.as_raw_fd(), 0o700) } != 0 {
            return Err("unsafe_file: failed to chmod temporary directory to 0700".to_string());
        }
        let meta = tmp_handle
            .metadata()
            .map_err(|_| "unsafe_file: failed to re-stat temporary directory".to_string())?;
        if meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
            return Err("unsafe_file: temporary directory mode is not 0700".to_string());
        }
        Ok(())
    })();

    if let Err(err) = prep {
        drop(tmp_handle);
        let _ =
            unsafe { libc::unlinkat(parent_fd.as_raw_fd(), c_tmp.as_ptr(), libc::AT_REMOVEDIR) };
        return Err(err);
    }

    match publish_no_clobber_at(&parent_fd, &c_tmp, &c_leaf) {
        Ok(()) => {
            let _ = parent_fd.sync_all();
            Ok((tmp_handle, ItemOutcome::Created))
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            drop(tmp_handle);
            let _ = unsafe {
                libc::unlinkat(parent_fd.as_raw_fd(), c_tmp.as_ptr(), libc::AT_REMOVEDIR)
            };
            let handle = open_verified_private_dir_at(&parent_fd, &c_leaf, uid)?;
            Ok((handle, ItemOutcome::Kept))
        }
        Err(_) => {
            drop(tmp_handle);
            let _ = unsafe {
                libc::unlinkat(parent_fd.as_raw_fd(), c_tmp.as_ptr(), libc::AT_REMOVEDIR)
            };
            Err("unsafe_file: failed to publish private directory".to_string())
        }
    }
}

#[cfg(unix)]
fn open_verified_private_dir_at(
    parent_fd: &fs::File,
    c_leaf: &std::ffi::CString,
    uid: u32,
) -> Result<fs::File, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;

    let fd = unsafe {
        libc::openat(
            parent_fd.as_raw_fd(),
            c_leaf.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(
            "unsafe_file: target directory is not an accessible real directory".to_string(),
        );
    }
    // SAFETY: fd was returned by openat and is owned by handle.
    let handle = unsafe { fs::File::from_raw_fd(fd) };
    let meta = handle
        .metadata()
        .map_err(|_| "unsafe_file: failed to stat directory".to_string())?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
        return Err(
            "unsafe_file: existing directory must be owned by current user with mode 0700"
                .to_string(),
        );
    }
    Ok(handle)
}

#[cfg(unix)]
fn ensure_user_owned_non_writable_dir(dir: &Path) -> Result<fs::File, String> {
    use std::os::unix::fs::MetadataExt;

    let handle = open_or_create_safe_dir_chain(dir)?;
    let meta = handle
        .metadata()
        .map_err(|_| "unsafe_file: failed to stat systemd user directory".to_string())?;
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(
            "unsafe_file: systemd user directory must be user-owned and not group/world-writable"
                .to_string(),
        );
    }
    Ok(handle)
}

#[cfg(unix)]
fn entry_exists_at(dir: &fs::File, name: &str) -> Result<bool, String> {
    use std::os::fd::AsRawFd;

    let cname = cstring_name(name)?;
    let mut stat_buf: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            cname.as_ptr(),
            &mut stat_buf,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(true)
    } else {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::NotFound {
            Ok(false)
        } else {
            Err("unsafe_file: cannot inspect directory entry".to_string())
        }
    }
}

#[cfg(unix)]
fn open_existing_file_at(
    dir: &fs::File,
    name: &str,
    required_mode: u32,
    strict_mode: bool,
) -> Result<fs::File, String> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;

    let cname = cstring_name(name)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err("unsafe_file: existing file is unreadable or a symlink".to_string());
    }
    // SAFETY: fd was returned by openat and is owned by file.
    let file = unsafe { fs::File::from_raw_fd(fd) };
    let meta = file
        .metadata()
        .map_err(|_| "unsafe_file: failed to stat existing file".to_string())?;
    let mode_ok = if strict_mode {
        meta.mode() & 0o7777 == required_mode
    } else {
        meta.mode() & 0o7022 == 0
    };
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || !mode_ok || meta.nlink() != 1
    {
        return Err(
            "unsafe_file: existing file failed ownership, mode, or link-count checks".to_string(),
        );
    }
    Ok(file)
}

#[cfg(unix)]
fn verify_existing_file_at(
    dir: &fs::File,
    name: &str,
    required_mode: u32,
    strict_mode: bool,
) -> Result<(), String> {
    let _ = open_existing_file_at(dir, name, required_mode, strict_mode)?;
    Ok(())
}

#[cfg(unix)]
fn bounded_read(file: fs::File, max_bytes: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;

    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unsafe_file: failed to read file".to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err("invalid_configuration: file exceeds size limit".to_string());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn validate_token_str(token: &str) -> Result<(), String> {
    if token.is_empty()
        || (token.len() as u64) > MAX_TOKEN_FILE_BYTES
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(
            "invalid_configuration: existing token must be non-empty printable ASCII without whitespace"
                .to_string(),
        );
    }
    Ok(())
}

#[cfg(unix)]
fn verify_token_file_content(file: fs::File) -> Result<(), String> {
    let bytes = bounded_read(file, MAX_TOKEN_FILE_BYTES)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| "invalid_configuration: existing token file is not valid UTF-8".to_string())?;
    validate_token_str(text.trim())
}

#[cfg(unix)]
fn verify_token_file_at(dir: &fs::File, name: &str) -> Result<(), String> {
    let file = open_existing_file_at(dir, name, 0o600, true)?;
    verify_token_file_content(file)
}

#[cfg(unix)]
fn verify_external_token_file(path: &Path) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "invalid_path: token file has no parent".to_string())?;
    let leaf = file_name_str(path)?;
    let parent_fd = open_safe_dir_from_root(parent)?;
    verify_token_file_at(&parent_fd, leaf)
}

#[cfg(unix)]
fn read_and_validate_existing_env(
    config_dir_fd: &fs::File,
    require_absolute_for_systemd: bool,
) -> Result<ParsedEnv, String> {
    let file = open_existing_file_at(config_dir_fd, "env", 0o600, true)?;
    let bytes = bounded_read(file, MAX_ENV_FILE_BYTES)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| "invalid_configuration: existing env file is not valid UTF-8".to_string())?;
    let parsed = parse_env_file(&text)?;

    if parsed.data.as_deref().is_none_or(str::is_empty) {
        return Err("invalid_configuration: existing env file must set BARKUP_DATA".to_string());
    }
    if parsed.token_file.is_none() && parsed.token.is_none() {
        return Err(
            "invalid_configuration: existing env file must set BARKUP_TOKEN_FILE or BARKUP_TOKEN"
                .to_string(),
        );
    }
    if parsed.token_file.as_deref().is_some_and(str::is_empty) {
        return Err(
            "invalid_configuration: BARKUP_TOKEN_FILE in existing env file must not be empty"
                .to_string(),
        );
    }
    if parsed.state_dir.as_deref().is_some_and(str::is_empty) {
        return Err(
            "invalid_configuration: BARKUP_STATE_DIR in existing env file must not be empty"
                .to_string(),
        );
    }
    if let Some(tok) = parsed.token.as_deref() {
        validate_token_str(tok)?;
    }

    if require_absolute_for_systemd {
        for (name, val) in [
            ("BARKUP_DATA", parsed.data.as_deref()),
            ("BARKUP_STATE_DIR", parsed.state_dir.as_deref()),
            ("BARKUP_TOKEN_FILE", parsed.token_file.as_deref()),
        ] {
            if let Some(raw) = val {
                let p = Path::new(raw);
                validate_path_chars(p)?;
                if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
                    return Err(format!(
                        "invalid_configuration: {name} in existing env file must be an absolute path for --systemd-user"
                    ));
                }
            }
        }
    }

    Ok(parsed)
}

#[cfg(target_os = "linux")]
fn publish_no_clobber_at(
    dir: &fs::File,
    c_tmp: &std::ffi::CString,
    c_final: &std::ffi::CString,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            dir.as_raw_fd(),
            c_tmp.as_ptr(),
            dir.as_raw_fd(),
            c_final.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn publish_no_clobber_at(
    dir: &fs::File,
    c_tmp: &std::ffi::CString,
    c_final: &std::ffi::CString,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    const RENAME_EXCL: libc::c_uint = 0x0000_0004;
    extern "C" {
        fn renameatx_np(
            fromfd: libc::c_int,
            from: *const libc::c_char,
            tofd: libc::c_int,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }

    let rc = unsafe {
        renameatx_np(
            dir.as_raw_fd(),
            c_tmp.as_ptr(),
            dir.as_raw_fd(),
            c_final.as_ptr(),
            RENAME_EXCL,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn publish_no_clobber_at(
    _dir: &fs::File,
    _c_tmp: &std::ffi::CString,
    _c_final: &std::ffi::CString,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic no-clobber rename unsupported on this platform",
    ))
}

#[cfg(unix)]
fn ensure_file_atomic_at(
    dir: &fs::File,
    name: &str,
    mode: u32,
    strict_mode: bool,
    generate: impl FnOnce() -> Vec<u8>,
) -> Result<ItemOutcome, String> {
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::MetadataExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    if entry_exists_at(dir, name)? {
        verify_existing_file_at(dir, name, mode, strict_mode)?;
        return Ok(ItemOutcome::Kept);
    }

    let c_final = cstring_name(name)?;
    let base_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();

    let (c_tmp, mut tmp_file) = {
        let mut opened = None;
        for attempt in 0..8u128 {
            let tmp_name = format!(".collie-barkup-init-{pid}-{}.tmp", base_nanos + attempt);
            let c_cand = cstring_name(&tmp_name)?;
            let fd = unsafe {
                libc::openat(
                    dir.as_raw_fd(),
                    c_cand.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    mode as libc::mode_t,
                )
            };
            if fd >= 0 {
                // SAFETY: fd was returned by openat and is owned by File.
                opened = Some((c_cand, unsafe { fs::File::from_raw_fd(fd) }));
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                return Err("unsafe_file: failed to create temporary file".to_string());
            }
        }
        opened.ok_or_else(|| "unsafe_file: could not allocate temporary file".to_string())?
    };

    let uid = unsafe { libc::geteuid() };
    let write_result = (|| -> Result<(), String> {
        if unsafe { libc::fchmod(tmp_file.as_raw_fd(), mode as libc::mode_t) } != 0 {
            return Err("unsafe_file: failed to set file permissions".to_string());
        }
        let bytes = generate();
        tmp_file
            .write_all(&bytes)
            .map_err(|_| "io_error: failed to write temporary file".to_string())?;
        tmp_file
            .sync_all()
            .map_err(|_| "io_error: failed to sync temporary file".to_string())?;
        let meta = tmp_file
            .metadata()
            .map_err(|_| "unsafe_file: failed to stat temporary file".to_string())?;
        let mode_ok = if strict_mode {
            meta.mode() & 0o7777 == mode
        } else {
            meta.mode() & 0o7022 == 0
        };
        if !meta.is_file() || meta.uid() != uid || !mode_ok || meta.nlink() != 1 {
            return Err(
                "unsafe_file: temporary file failed ownership, mode, or link-count verification"
                    .to_string(),
            );
        }
        Ok(())
    })();

    if let Err(err) = write_result {
        drop(tmp_file);
        let _ = unsafe { libc::unlinkat(dir.as_raw_fd(), c_tmp.as_ptr(), 0) };
        return Err(err);
    }
    drop(tmp_file);

    match publish_no_clobber_at(dir, &c_tmp, &c_final) {
        Ok(()) => {
            dir.sync_all()
                .map_err(|_| "io_error: failed to sync parent directory".to_string())?;
            Ok(ItemOutcome::Created)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = unsafe { libc::unlinkat(dir.as_raw_fd(), c_tmp.as_ptr(), 0) };
            verify_existing_file_at(dir, name, mode, strict_mode)?;
            Ok(ItemOutcome::Kept)
        }
        Err(_) => {
            let _ = unsafe { libc::unlinkat(dir.as_raw_fd(), c_tmp.as_ptr(), 0) };
            Err("unsafe_file: failed to publish file atomically".to_string())
        }
    }
}

#[cfg(unix)]
fn systemctl_is_active(unit: &str) -> Result<bool, String> {
    use std::process::Command;

    let output = Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", unit])
        .output()
        .map_err(|_| {
            format!("systemd_unavailable: failed to run systemctl --user is-active {unit}")
        })?;
    Ok(output.status.success())
}

#[cfg(unix)]
fn systemctl_is_enabled(unit: &str) -> Result<bool, String> {
    use std::process::Command;

    let output = Command::new("systemctl")
        .args(["--user", "is-enabled", unit])
        .output()
        .map_err(|_| {
            format!("systemd_unavailable: failed to run systemctl --user is-enabled {unit}")
        })?;
    Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "enabled")
}

#[cfg(unix)]
async fn enable_and_verify_systemd_user(expected: &ExpectedServiceConfig) -> Result<(), String> {
    enable_and_verify_systemd_user_with(
        expected,
        20,
        std::time::Duration::from_millis(250),
        active_service_listener,
        {
            let check_file = expected.token_file.is_some();
            move |addr| crate::probe_health_with_token_check(addr, check_file)
        },
    )
    .await
}

#[cfg(unix)]
async fn enable_and_verify_systemd_user_with<F, P>(
    expected: &ExpectedServiceConfig,
    max_attempts: usize,
    probe_interval: std::time::Duration,
    find_listener: F,
    probe_fn: P,
) -> Result<(), String>
where
    F: Fn(&ExpectedServiceConfig) -> Option<(u32, String)>,
    P: Fn(SocketAddr) -> Result<(), String> + Copy + Send + 'static,
{
    use std::process::Command;

    const UNIT: &str = "collie-barkup.service";

    let reload = Command::new("systemctl")
        .args(["--user", "daemon-reload"])
        .status()
        .map_err(|_| {
            "systemd_unavailable: failed to run systemctl --user daemon-reload".to_string()
        })?;
    if !reload.success() {
        return Err("systemd_unavailable: systemctl --user daemon-reload failed".to_string());
    }

    let was_active = systemctl_is_active(UNIT)?;
    let was_enabled = systemctl_is_enabled(UNIT)?;

    // A concurrent start can join the same job. Even success gives us no
    // exclusive ownership, so never stop the unit on a later failure.
    if !was_active {
        let start = Command::new("systemctl")
            .args(["--user", "start", UNIT])
            .status()
            .map_err(|_| {
                format!("systemd_unavailable: failed to run systemctl --user start {UNIT}")
            })?;
        if !start.success() {
            return Err(format!(
                "systemd_unavailable: systemctl --user start {UNIT} failed"
            ));
        }
    }

    let mut ready = false;
    let probe_addr = crate::probe_addr_for_bind(expected.bind);
    for attempt in 0..max_attempts {
        if let Some((pid, inode)) = find_listener(expected) {
            let probe_ok = tokio::task::spawn_blocking(move || probe_fn(probe_addr))
                .await
                .is_ok_and(|res| res.is_ok());
            if probe_ok && find_listener(expected) == Some((pid, inode)) {
                ready = true;
                break;
            }
        }
        if attempt + 1 < max_attempts {
            tokio::time::sleep(probe_interval).await;
        }
    }

    if !ready {
        return Err(
            "service_not_ready: collie-barkup.service did not pass live health verification"
                .to_string(),
        );
    }

    if !was_enabled {
        let enable = Command::new("systemctl")
            .args(["--user", "enable", UNIT])
            .status()
            .map_err(|_| {
                format!("systemd_unavailable: failed to run systemctl --user enable {UNIT}")
            })?;
        if !enable.success() {
            return Err(format!(
                "systemd_unavailable: systemctl --user enable {UNIT} failed"
            ));
        }
    }

    Ok(())
}

#[cfg(unix)]
fn active_service_listener(expected: &ExpectedServiceConfig) -> Option<(u32, String)> {
    let pid = active_user_service_pid()?;
    if !verify_process_environ(pid, expected) {
        return None;
    }
    let inode = process_listener_inode(pid, expected.bind)?;
    Some((pid, inode))
}

#[cfg(unix)]
fn active_user_service_pid() -> Option<u32> {
    use std::process::Command;

    let output = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "ActiveState",
            "-p",
            "SubState",
            "-p",
            "MainPID",
            "collie-barkup.service",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let mut active = None;
    let mut sub = None;
    let mut pid = None;
    for line in text.lines() {
        if let Some((key, val)) = line.split_once('=') {
            match key.trim() {
                "ActiveState" => active = Some(val.trim()),
                "SubState" => sub = Some(val.trim()),
                "MainPID" => pid = val.trim().parse::<u32>().ok(),
                _ => {}
            }
        }
    }
    if active == Some("active") && sub == Some("running") && pid.is_some_and(|p| p > 0) {
        pid
    } else {
        None
    }
}

#[cfg(any(target_os = "linux", all(unix, test)))]
fn normalize_absolute_no_parent(raw: &str) -> Option<PathBuf> {
    let path = Path::new(raw);
    if !path.is_absolute() || validate_path_chars(path).is_err() {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
            other => normalized.push(other.as_os_str()),
        }
    }
    if normalized.parent().is_none() || normalized.file_name().is_none() {
        return None;
    }
    Some(normalized)
}

#[cfg(any(target_os = "linux", all(unix, test)))]
fn verify_proc_environ_bytes(bytes: &[u8], expected: &ExpectedServiceConfig) -> bool {
    let mut proc_data: Option<&str> = None;
    let mut proc_state_dir: Option<&str> = None;
    let mut proc_bind: Option<&str> = None;
    let mut proc_token_file: Option<&str> = None;
    let mut proc_token: Option<&[u8]> = None;

    for entry in bytes.split(|b| *b == 0) {
        if let Some(v) = entry.strip_prefix(b"BARKUP_DATA=") {
            proc_data = std::str::from_utf8(v).ok();
        } else if let Some(v) = entry.strip_prefix(b"BARKUP_STATE_DIR=") {
            proc_state_dir = std::str::from_utf8(v).ok();
        } else if let Some(v) = entry.strip_prefix(b"BARKUP_BIND=") {
            proc_bind = std::str::from_utf8(v).ok();
        } else if let Some(v) = entry.strip_prefix(b"BARKUP_TOKEN_FILE=") {
            proc_token_file = std::str::from_utf8(v).ok();
        } else if let Some(v) = entry.strip_prefix(b"BARKUP_TOKEN=") {
            proc_token = Some(v);
        }
    }

    let Some(proc_data_path) = proc_data.and_then(normalize_absolute_no_parent) else {
        return false;
    };
    if proc_data_path != expected.data_dir {
        return false;
    }

    let proc_state_path = match proc_state_dir {
        Some(raw) => match normalize_absolute_no_parent(raw) {
            Some(p) => p,
            None => return false,
        },
        None => proc_data_path,
    };
    if proc_state_path != expected.state_dir {
        return false;
    }

    let proc_bind_addr: SocketAddr = match proc_bind {
        Some(raw) => match raw.parse() {
            Ok(addr) => addr,
            Err(_) => return false,
        },
        None => match DEFAULT_BIND.parse() {
            Ok(addr) => addr,
            Err(_) => return false,
        },
    };
    if proc_bind_addr.port() == 0 || proc_bind_addr != expected.bind {
        return false;
    }

    if let Some(expected_tf) = &expected.token_file {
        let Some(proc_tf) = proc_token_file.and_then(normalize_absolute_no_parent) else {
            return false;
        };
        if proc_tf != *expected_tf {
            return false;
        }
    } else if let Some(expected_tok) = &expected.inline_token {
        if proc_token_file.is_some() || proc_token != Some(expected_tok.as_bytes()) {
            return false;
        }
    } else {
        return false;
    }

    true
}

#[cfg(target_os = "linux")]
fn verify_process_environ(pid: u32, expected: &ExpectedServiceConfig) -> bool {
    let Ok(bytes) = fs::read(format!("/proc/{pid}/environ")) else {
        return false;
    };
    verify_proc_environ_bytes(&bytes, expected)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn verify_process_environ(_pid: u32, _expected: &ExpectedServiceConfig) -> bool {
    true
}

#[cfg(any(target_os = "linux", all(unix, test)))]
fn proc_net_local_address(addr: SocketAddr) -> (&'static str, String) {
    let port = addr.port();
    match addr {
        SocketAddr::V4(v4) => {
            let word = u32::from_ne_bytes(v4.ip().octets());
            ("/proc/net/tcp", format!("{word:08X}:{port:04X}"))
        }
        SocketAddr::V6(v6) => {
            let octets = v6.ip().octets();
            let w0 = u32::from_ne_bytes([octets[0], octets[1], octets[2], octets[3]]);
            let w1 = u32::from_ne_bytes([octets[4], octets[5], octets[6], octets[7]]);
            let w2 = u32::from_ne_bytes([octets[8], octets[9], octets[10], octets[11]]);
            let w3 = u32::from_ne_bytes([octets[12], octets[13], octets[14], octets[15]]);
            (
                "/proc/net/tcp6",
                format!("{w0:08X}{w1:08X}{w2:08X}{w3:08X}:{port:04X}"),
            )
        }
    }
}

#[cfg(target_os = "linux")]
fn process_listener_inode(pid: u32, addr: SocketAddr) -> Option<String> {
    let (proc_file, target_local) = proc_net_local_address(addr);
    let table = fs::read_to_string(proc_file).ok()?;
    let mut inodes = std::collections::HashSet::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // fields[1] = local_address, fields[3] = st (0A == TCP_LISTEN), fields[9] = inode
        if fields.len() >= 10 && fields[1] == target_local && fields[3] == "0A" && fields[9] != "0"
        {
            inodes.insert(fields[9].to_string());
        }
    }
    if inodes.is_empty() {
        return None;
    }
    let entries = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    for entry in entries.flatten() {
        if let Ok(target) = fs::read_link(entry.path()) {
            if let Some(s) = target.to_str() {
                if let Some(inode) = s.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']')) {
                    if inodes.contains(inode) {
                        return Some(inode.to_string());
                    }
                }
            }
        }
    }
    None
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_listener_inode(_pid: u32, _addr: SocketAddr) -> Option<String> {
    Some(String::new())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "collie-barkup-init-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run_sync(args: &InitArgs) -> Result<Value, String> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(args))
    }

    fn base_args(config_dir: PathBuf, data_dir: PathBuf) -> InitArgs {
        InitArgs {
            config_dir: Some(config_dir),
            data_dir: Some(data_dir),
            state_dir: None,
            bind: DEFAULT_BIND.to_string(),
            systemd_user: false,
            enable: false,
        }
    }

    #[test]
    fn init_rejects_unsafe_permissions_symlinks_traversal_control_chars_and_collisions() {
        let root = unique_temp_dir("unsafe");
        let config_dir = root.join("config");
        let data_dir = root.join("data");

        // Reject invalid bind and port 0 before touching the filesystem.
        for bad_bind in ["not-an-addr", "127.0.0.1:0", "[::1]:0"] {
            let mut args = base_args(config_dir.clone(), data_dir.clone());
            args.bind = bad_bind.to_string();
            assert!(run_sync(&args).is_err(), "accepted bad bind {bad_bind}");
            assert!(!config_dir.exists());
        }

        // Reject empty paths, ParentDir (`..`), and control chars before creating anything.
        for bad_path in [
            PathBuf::from(""),
            root.join("a/../config"),
            PathBuf::from(format!("{}/bad\nname", root.display())),
            PathBuf::from(format!("{}/bad\rname", root.display())),
            PathBuf::from(format!("{}/bad\x07name", root.display())),
        ] {
            let args = base_args(bad_path, data_dir.clone());
            assert!(run_sync(&args).is_err());
            assert!(!data_dir.exists());
        }

        // Reject colliding / overlapping paths (equal and ancestor/descendant).
        let overlap = root.join("overlap");
        for (c, d, s) in [
            (overlap.clone(), overlap.clone(), None),
            (overlap.clone(), overlap.join("data"), None),
            (overlap.join("config"), overlap.clone(), None),
            (
                root.join("cfg1"),
                overlap.clone(),
                Some(overlap.join("state")),
            ),
            (
                root.join("cfg2"),
                overlap.join("data"),
                Some(overlap.clone()),
            ),
            (
                root.join("cfg3"),
                root.join("data3"),
                Some(root.join("cfg3").join("state")),
            ),
        ] {
            let mut args = base_args(c, d);
            args.state_dir = s;
            assert!(run_sync(&args).is_err());
            assert!(!overlap.exists());
        }

        // Symlink-aliased collision is caught via canonicalizing existing ancestors.
        let real_base = root.join("real-base");
        let link_base = root.join("link-base");
        fs::create_dir(&real_base).unwrap();
        std::os::unix::fs::symlink(&real_base, &link_base).unwrap();
        let args = base_args(real_base.join("same"), link_base.join("same"));
        assert!(run_sync(&args).is_err());
        assert!(!real_base.join("same").exists());

        // Non-sticky group/world-writable parent is rejected before creating a child dir.
        let writable_parent = root.join("world-writable");
        fs::create_dir(&writable_parent).unwrap();
        fs::set_permissions(&writable_parent, fs::Permissions::from_mode(0o777)).unwrap();
        let args = base_args(writable_parent.join("config"), data_dir.clone());
        assert!(run_sync(&args).is_err());
        assert!(!writable_parent.join("config").exists());

        // Unsafe 0755 config_dir is rejected.
        fs::create_dir(&config_dir).unwrap();
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let args = base_args(config_dir.clone(), data_dir.clone());
        assert!(run_sync(&args).is_err());

        // Existing setgid 2700 config_dir is rejected.
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o2700)).unwrap();
        assert!(run_sync(&args).is_err());

        // Fix config_dir to 0700, then plant a symlink at token.
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let external = root.join("elsewhere");
        fs::write(&external, "secret-target\n").unwrap();
        std::os::unix::fs::symlink(&external, config_dir.join("token")).unwrap();
        assert!(run_sync(&args).is_err());
        assert_eq!(fs::read_to_string(&external).unwrap(), "secret-target\n");
        fs::remove_file(config_dir.join("token")).unwrap();

        // Plant a 0644 existing token file: must fail closed and never overwrite.
        fs::write(config_dir.join("token"), "existingtoken\n").unwrap();
        fs::set_permissions(config_dir.join("token"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(run_sync(&args).is_err());
        assert_eq!(
            fs::read_to_string(config_dir.join("token")).unwrap(),
            "existingtoken\n"
        );

        // Invalid token content (whitespace) with 0600 mode: must fail closed and never overwrite.
        fs::write(config_dir.join("token"), "bad token with space\n").unwrap();
        fs::set_permissions(config_dir.join("token"), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(run_sync(&args).is_err());
        assert_eq!(
            fs::read_to_string(config_dir.join("token")).unwrap(),
            "bad token with space\n"
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn init_clears_inherited_setgid_on_newly_created_dirs() {
        let root = unique_temp_dir("setgid");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o2700)).unwrap();
        let config_dir = root.join("config");
        let data_dir = root.join("data");
        let state_dir = root.join("state");
        let mut args = base_args(config_dir.clone(), data_dir.clone());
        args.state_dir = Some(state_dir.clone());

        let result = run_sync(&args).unwrap();
        assert_eq!(result["enabled"], json!(false));
        assert_eq!(result["ready"], json!(false));
        for dir in [&config_dir, &data_dir, &state_dir] {
            assert_eq!(
                fs::metadata(dir).unwrap().permissions().mode() & 0o7777,
                0o700
            );
        }
        assert_eq!(
            fs::metadata(config_dir.join("token"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o600
        );
        assert_eq!(
            fs::metadata(config_dir.join("env"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o600
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn init_is_strictly_idempotent_and_preserves_existing_files() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("idempotent");
        let xdg_config = root.join("xdg-config");
        fs::create_dir(&xdg_config).unwrap();
        let old_xdg = env::var_os("XDG_CONFIG_HOME");
        env::set_var("XDG_CONFIG_HOME", &xdg_config);

        let config_dir = root.join("config");
        let data_dir = root.join("data");
        let mut args = base_args(config_dir.clone(), data_dir.clone());
        args.systemd_user = true;

        let first = run_sync(&args).unwrap();
        assert_eq!(
            first["created"],
            json!([
                "config_dir",
                "data_dir",
                "token_file",
                "env_file",
                "systemd_unit"
            ])
        );
        assert_eq!(first["kept"], json!([]));

        let token_bytes = fs::read(config_dir.join("token")).unwrap();
        let env_bytes = fs::read(config_dir.join("env")).unwrap();
        let unit_path = xdg_config.join("systemd/user/collie-barkup.service");
        let unit_bytes = fs::read(&unit_path).unwrap();

        // Customize the unit file slightly (still valid 0644) to prove it is never overwritten.
        let mut custom_unit = unit_bytes.clone();
        custom_unit.extend_from_slice(b"# user custom comment\n");
        fs::write(&unit_path, &custom_unit).unwrap();

        let second = run_sync(&args).unwrap();
        assert_eq!(second["created"], json!([]));
        assert_eq!(
            second["kept"],
            json!([
                "config_dir",
                "env_file",
                "data_dir",
                "token_file",
                "systemd_unit"
            ])
        );
        assert_eq!(fs::read(config_dir.join("token")).unwrap(), token_bytes);
        assert_eq!(fs::read(config_dir.join("env")).unwrap(), env_bytes);
        assert_eq!(fs::read(&unit_path).unwrap(), custom_unit);

        match old_xdg {
            Some(v) => env::set_var("XDG_CONFIG_HOME", v),
            None => env::remove_var("XDG_CONFIG_HOME"),
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn init_accepts_preexisting_dirs_under_readonly_parent() {
        let root = unique_temp_dir("readonly-parent");
        let ro_parent = root.join("ro");
        let config_dir = ro_parent.join("config");
        let data_dir = ro_parent.join("data");
        fs::create_dir(&ro_parent).unwrap();
        fs::create_dir(&config_dir).unwrap();
        fs::create_dir(&data_dir).unwrap();
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700)).unwrap();
        // Make the parent directory read-only (simulating a --read-only container root / or /etc).
        fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o555)).unwrap();

        let args = base_args(config_dir.clone(), data_dir.clone());
        let res = run_sync(&args);

        // Restore parent permissions before asserting so cleanup always succeeds.
        fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o755)).unwrap();
        let result = res.unwrap();
        assert_eq!(result["kept"], json!(["config_dir", "data_dir"]));
        assert_eq!(result["created"], json!(["token_file", "env_file"]));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn init_rejects_relative_paths_in_existing_env_for_systemd_user() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("rel-env");
        let xdg_config = root.join("xdg-config");
        fs::create_dir(&xdg_config).unwrap();
        let old_xdg = env::var_os("XDG_CONFIG_HOME");
        env::set_var("XDG_CONFIG_HOME", &xdg_config);

        let config_dir = root.join("config");
        let data_dir = root.join("data");
        fs::create_dir(&config_dir).unwrap();
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            config_dir.join("env"),
            "BARKUP_DATA=relative/data\nBARKUP_TOKEN=validtoken123\n",
        )
        .unwrap();
        fs::set_permissions(config_dir.join("env"), fs::Permissions::from_mode(0o600)).unwrap();

        let mut args = base_args(config_dir.clone(), data_dir.clone());
        args.systemd_user = true;
        assert!(run_sync(&args).is_err());
        assert!(!xdg_config
            .join("systemd/user/collie-barkup.service")
            .exists());

        match old_xdg {
            Some(v) => env::set_var("XDG_CONFIG_HOME", v),
            None => env::remove_var("XDG_CONFIG_HOME"),
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn systemd_unit_preserves_dollar_escapes_percent_and_disables_exec_env_expansion() {
        let unit = render_systemd_user_unit(
            "/opt/my $app/\"bin\"/collie-barkup",
            "/home/user/my $config/100%/env",
        )
        .unwrap();
        assert!(unit.contains("ExecStart=:\"/opt/my $app/\\\"bin\\\"/collie-barkup\" serve\n"));
        assert!(unit.contains("EnvironmentFile=/home/user/my $config/100%%/env\n"));
        assert!(unit.contains("UMask=0077\n"));
        assert!(unit.contains("NoNewPrivileges=yes\n"));
        assert!(unit.contains("MemoryMax=512M\n"));
        assert!(!unit.contains("TasksMax="));
        assert!(render_systemd_user_unit("/tmp/bad\nExecStart=/bin/sh", "/etc/env").is_err());
        assert!(render_systemd_user_unit("/usr/bin/cb", "/etc/bad\nenv").is_err());
        assert!(render_systemd_user_unit("/usr/bin/cb", "relative/env").is_err());
        assert!(render_systemd_user_unit("/usr/bin/cb", "/etc/glob*/env").is_err());
        assert!(render_systemd_user_unit("/usr/bin/cb", "/etc/back\\slash/env").is_err());
    }

    #[test]
    fn env_file_format_and_parse_round_trip() {
        let data = Path::new("/home/user/my $data/\"quoted\"/\\dir");
        let state = Path::new("/home/user/state");
        let token = Path::new("/home/user/config/token");
        let bind: SocketAddr = "[::1]:18082".parse().unwrap();
        let rendered = render_env_file(data, Some(state), bind, token).unwrap();
        let parsed = parse_env_file(&rendered).unwrap();
        assert_eq!(parsed.data.as_deref(), data.to_str());
        assert_eq!(parsed.state_dir.as_deref(), state.to_str());
        assert_eq!(parsed.bind.as_deref(), Some("[::1]:18082"));
        assert_eq!(parsed.token_file.as_deref(), token.to_str());
    }

    #[test]
    fn symlink_targets_must_not_skip_unchecked_components() {
        let expand = |target: &str| {
            expand_symlink_target(Path::new("/var"), Path::new(target), &Default::default())
        };
        assert_eq!(expand("home").unwrap(), Path::new("/var/home"));
        assert!(expand("link/../home").is_err());
        assert!(expand("/var/link/../home").is_err());
    }

    #[test]
    fn proc_net_local_address_formats_ipv4_and_ipv6() {
        let (f4, s4) = proc_net_local_address("127.0.0.1:18082".parse().unwrap());
        assert_eq!(f4, "/proc/net/tcp");
        assert!(s4.ends_with(":46A2"));
        let (f6, s6) = proc_net_local_address("[::1]:18082".parse().unwrap());
        assert_eq!(f6, "/proc/net/tcp6");
        assert_eq!(s6.len(), 32 + 1 + 4);
        assert!(s6.ends_with(":46A2"));
    }

    #[test]
    fn init_walks_every_ancestor_for_symlinks_writable_dirs_and_external_token() {
        use std::os::unix::fs::MetadataExt;

        let root = unique_temp_dir("ancestor-walk");

        // 1. Symlink higher up in the ancestor chain (with a real directory below it) MUST fail.
        let real_dir = root.join("real");
        let real_sub = real_dir.join("sub");
        fs::create_dir_all(&real_sub).unwrap();
        let link_dir = root.join("link");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
        let args = base_args(link_dir.join("sub").join("config"), root.join("data1"));
        assert!(run_sync(&args).is_err());
        assert!(!real_sub.join("config").exists());

        // 2. Non-sticky world-writable ancestor higher up (with a 0755 dir below it) MUST fail.
        let writable = root.join("writable");
        let safe_sub = writable.join("safe-sub");
        fs::create_dir_all(&safe_sub).unwrap();
        fs::set_permissions(&safe_sub, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&writable, fs::Permissions::from_mode(0o777)).unwrap();
        let args = base_args(safe_sub.join("config"), root.join("data2"));
        assert!(run_sync(&args).is_err());
        assert!(!safe_sub.join("config").exists());

        // 3. External BARKUP_TOKEN_FILE under a higher-up symlink or writable ancestor MUST fail.
        let tok_via_link = link_dir.join("sub").join("ext-token");
        fs::write(real_sub.join("ext-token"), "validtoken123\n").unwrap();
        fs::set_permissions(
            real_sub.join("ext-token"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert!(verify_external_token_file(&tok_via_link).is_err());

        let tok_via_writable = safe_sub.join("ext-token");
        fs::write(&tok_via_writable, "validtoken123\n").unwrap();
        fs::set_permissions(&tok_via_writable, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(verify_external_token_file(&tok_via_writable).is_err());

        // Restore writable perms before cleanup / further checks.
        fs::set_permissions(&writable, fs::Permissions::from_mode(0o755)).unwrap();

        // 4. Default path resolution rejects a user-owned symlink in XDG_CONFIG_HOME.
        {
            let _guard = ENV_LOCK.lock().unwrap();
            let old_xdg = env::var_os("XDG_CONFIG_HOME");
            env::set_var("XDG_CONFIG_HOME", link_dir.join("sub"));
            assert!(default_config_dir().is_err());
            match old_xdg {
                Some(v) => env::set_var("XDG_CONFIG_HOME", v),
                None => env::remove_var("XDG_CONFIG_HOME"),
            }
        }

        // 5. On hosts where /home is a root-owned symlink inside root-owned non-writable /,
        // canonicalize_root_symlink_prefix resolves it to a symlink-free path accepted by
        // open_safe_dir_from_root.
        if let (Ok(root_meta), Ok(home_lmeta)) = (fs::metadata("/"), fs::symlink_metadata("/home"))
        {
            if is_root_non_writable_dir(&root_meta)
                && home_lmeta.file_type().is_symlink()
                && home_lmeta.uid() == 0
            {
                let candidate = PathBuf::from("/home/nonexistent-collie-barkup-check/config");
                let resolved = canonicalize_root_symlink_prefix(&candidate).unwrap();
                assert!(!resolved.starts_with("/home/"));
                let existing_prefix = resolved.parent().unwrap().parent().unwrap();
                assert!(open_safe_dir_from_root(existing_prefix).is_ok());
            }
        }

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn existing_env_requires_data_and_token_and_validates_consistently() {
        let root = unique_temp_dir("env-validation");
        let config_dir = root.join("config");
        let data_dir = root.join("data");
        fs::create_dir(&config_dir).unwrap();
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let env_path = config_dir.join("env");

        let write_env = |body: &str| {
            fs::write(&env_path, body).unwrap();
            fs::set_permissions(&env_path, fs::Permissions::from_mode(0o600)).unwrap();
        };

        // Comment-only 0600 env file MUST fail.
        write_env("# comment only\n");
        assert!(run_sync(&base_args(config_dir.clone(), data_dir.clone())).is_err());

        // Missing token var MUST fail.
        write_env(&format!("BARKUP_DATA={}\n", data_dir.display()));
        assert!(run_sync(&base_args(config_dir.clone(), data_dir.clone())).is_err());

        // Missing BARKUP_DATA MUST fail.
        write_env("BARKUP_TOKEN=validtoken123\n");
        assert!(run_sync(&base_args(config_dir.clone(), data_dir.clone())).is_err());

        // Invalid inline BARKUP_TOKEN (whitespace) MUST fail.
        write_env(&format!(
            "BARKUP_DATA={}\nBARKUP_TOKEN=\"bad token\"\n",
            data_dir.display()
        ));
        assert!(run_sync(&base_args(config_dir.clone(), data_dir.clone())).is_err());

        // Valid BARKUP_DATA + inline BARKUP_TOKEN succeeds.
        write_env(&format!(
            "BARKUP_DATA={}\nBARKUP_TOKEN=validtoken123\n",
            data_dir.display()
        ));
        let ok = run_sync(&base_args(config_dir.clone(), data_dir.clone())).unwrap();
        assert_eq!(ok["data_dir"], json!(data_dir.to_str().unwrap()));
        assert_eq!(ok["token_file"], Value::Null);

        // adopt_existing_env rejects unsafe external token file consistently.
        let ext_token = root.join("bad-mode-token");
        fs::write(&ext_token, "validtoken123\n").unwrap();
        fs::set_permissions(&ext_token, fs::Permissions::from_mode(0o644)).unwrap();
        write_env(&format!(
            "BARKUP_DATA={}\nBARKUP_TOKEN_FILE={}\n",
            data_dir.display(),
            ext_token.display()
        ));
        let config_fd = open_safe_dir_from_root(&config_dir).unwrap();
        let mut created = Vec::new();
        let mut kept = Vec::new();
        assert!(adopt_existing_env(
            &config_dir,
            &config_fd,
            &config_dir.join("token"),
            &env_path,
            false,
            None,
            &mut created,
            &mut kept,
        )
        .is_err());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn verify_proc_environ_rejects_mismatched_bind_state_dir_data_and_token() {
        let expected_default_state = ExpectedServiceConfig {
            data_dir: PathBuf::from("/var/lib/barkup/data"),
            state_dir: PathBuf::from("/var/lib/barkup/data"),
            bind: "127.0.0.1:18082".parse().unwrap(),
            token_file: Some(PathBuf::from("/etc/barkup/token")),
            inline_token: None,
        };

        // Exact match with implicit default BARKUP_STATE_DIR and BARKUP_BIND.
        let matching = b"BARKUP_DATA=/var/lib/barkup/data\0BARKUP_TOKEN_FILE=/etc/barkup/token\0";
        assert!(verify_proc_environ_bytes(matching, &expected_default_state));

        // Live BARKUP_BIND differs from validated config -> MUST fail.
        let wrong_bind = b"BARKUP_DATA=/var/lib/barkup/data\0BARKUP_BIND=127.0.0.1:19999\0BARKUP_TOKEN_FILE=/etc/barkup/token\0";
        assert!(!verify_proc_environ_bytes(
            wrong_bind,
            &expected_default_state
        ));

        // Validated config has custom BARKUP_BIND, live omits it (defaults to 18082) -> MUST fail.
        let mut expected_custom_bind = expected_default_state.clone();
        expected_custom_bind.bind = "127.0.0.1:19090".parse().unwrap();
        assert!(!verify_proc_environ_bytes(matching, &expected_custom_bind));

        // Live sets a different BARKUP_STATE_DIR when validated defaults state_dir to data_dir -> MUST fail.
        let wrong_state = b"BARKUP_DATA=/var/lib/barkup/data\0BARKUP_STATE_DIR=/var/lib/barkup/other-state\0BARKUP_BIND=127.0.0.1:18082\0BARKUP_TOKEN_FILE=/etc/barkup/token\0";
        assert!(!verify_proc_environ_bytes(
            wrong_state,
            &expected_default_state
        ));

        // Validated config sets distinct BARKUP_STATE_DIR, live omits it -> MUST fail.
        let mut expected_distinct_state = expected_default_state.clone();
        expected_distinct_state.state_dir = PathBuf::from("/var/lib/barkup/state");
        assert!(!verify_proc_environ_bytes(
            matching,
            &expected_distinct_state
        ));

        // Matching distinct BARKUP_STATE_DIR -> passes.
        let matching_distinct = b"BARKUP_DATA=/var/lib/barkup/data\0BARKUP_STATE_DIR=/var/lib/barkup/state\0BARKUP_BIND=127.0.0.1:18082\0BARKUP_TOKEN_FILE=/etc/barkup/token\0";
        assert!(verify_proc_environ_bytes(
            matching_distinct,
            &expected_distinct_state
        ));

        // Inline BARKUP_TOKEN matches only when BARKUP_TOKEN_FILE is absent.
        let expected_inline = ExpectedServiceConfig {
            data_dir: PathBuf::from("/var/lib/barkup/data"),
            state_dir: PathBuf::from("/var/lib/barkup/data"),
            bind: "127.0.0.1:18082".parse().unwrap(),
            token_file: None,
            inline_token: Some("secret123".to_string()),
        };
        let matching_inline = b"BARKUP_DATA=/var/lib/barkup/data\0BARKUP_TOKEN=secret123\0";
        assert!(verify_proc_environ_bytes(matching_inline, &expected_inline));
        let shadowed_inline = b"BARKUP_DATA=/var/lib/barkup/data\0BARKUP_TOKEN=secret123\0BARKUP_TOKEN_FILE=/etc/barkup/token\0";
        assert!(!verify_proc_environ_bytes(
            shadowed_inline,
            &expected_inline
        ));
    }

    #[test]
    fn enable_starts_verifies_readiness_before_enabling_and_never_stops_a_shared_unit() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = unique_temp_dir("systemd-order");
        let bin_dir = root.join("bin");
        fs::create_dir(&bin_dir).unwrap();
        let log_file = root.join("systemctl.log");
        let active_flag = root.join("is_active");
        let enabled_flag = root.join("is_enabled");

        let fake_systemctl = bin_dir.join("systemctl");
        fs::write(
            &fake_systemctl,
            format!(
                "#!/bin/sh\n\
                 echo \"$*\" >> \"{}\"\n\
                 case \"$2\" in\n\
                   is-active) [ -f \"{}\" ] ;;\n\
                   is-enabled) if [ -f \"{}\" ]; then echo enabled; exit 0; else echo disabled; exit 1; fi ;;\n\
                   *) exit 0 ;;\n\
                 esac\n",
                log_file.display(),
                active_flag.display(),
                enabled_flag.display(),
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_systemctl, fs::Permissions::from_mode(0o755)).unwrap();

        let old_path = env::var_os("PATH");
        let mut new_path = std::ffi::OsString::from(&bin_dir);
        if let Some(ref existing) = old_path {
            new_path.push(":");
            new_path.push(existing);
        }
        env::set_var("PATH", &new_path);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let expected = ExpectedServiceConfig {
            data_dir: PathBuf::from("/var/lib/barkup/data"),
            state_dir: PathBuf::from("/var/lib/barkup/data"),
            bind: "127.0.0.1:19123".parse().unwrap(),
            token_file: Some(PathBuf::from("/etc/barkup/token")),
            inline_token: None,
        };

        // Case 1: Failed is-active can mean activating. A successful start may join another job.
        let _ = fs::remove_file(&log_file);
        let _ = fs::remove_file(&active_flag);
        let _ = fs::remove_file(&enabled_flag);
        let res = rt.block_on(enable_and_verify_systemd_user_with(
            &expected,
            1,
            std::time::Duration::from_millis(1),
            |_| None,
            |_| Ok(()),
        ));
        assert!(res.is_err());
        let calls: Vec<String> = fs::read_to_string(&log_file)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            calls,
            vec![
                "--user daemon-reload",
                "--user is-active --quiet collie-barkup.service",
                "--user is-enabled collie-barkup.service",
                "--user start collie-barkup.service",
            ]
        );

        // Case 2: Preexisting active + disabled, readiness fails (e.g. live env mismatch) ->
        // preserves active state (no start, no stop, no enable).
        let _ = fs::remove_file(&log_file);
        fs::write(&active_flag, "1").unwrap();
        let res = rt.block_on(enable_and_verify_systemd_user_with(
            &expected,
            1,
            std::time::Duration::from_millis(1),
            |_| None,
            |_| Ok(()),
        ));
        assert!(res.is_err());
        let calls: Vec<String> = fs::read_to_string(&log_file)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            calls,
            vec![
                "--user daemon-reload",
                "--user is-active --quiet collie-barkup.service",
                "--user is-enabled collie-barkup.service",
            ]
        );

        // Case 3: Inactive + disabled, readiness passes -> starts, probes expected bind, then enables.
        let _ = fs::remove_file(&log_file);
        let _ = fs::remove_file(&active_flag);
        let res = rt.block_on(enable_and_verify_systemd_user_with(
            &expected,
            1,
            std::time::Duration::from_millis(1),
            |_| Some((4242, "12345".to_string())),
            |addr| {
                if addr == "127.0.0.1:19123".parse::<SocketAddr>().unwrap() {
                    Ok(())
                } else {
                    Err("wrong probe addr".to_string())
                }
            },
        ));
        assert!(res.is_ok());
        let calls: Vec<String> = fs::read_to_string(&log_file)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            calls,
            vec![
                "--user daemon-reload",
                "--user is-active --quiet collie-barkup.service",
                "--user is-enabled collie-barkup.service",
                "--user start collie-barkup.service",
                "--user enable collie-barkup.service",
            ]
        );

        match old_path {
            Some(v) => env::set_var("PATH", v),
            None => env::remove_var("PATH"),
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
