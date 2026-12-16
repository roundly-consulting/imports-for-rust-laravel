//! The package settings (`IMPORTS_*`, the PHP twin's `config/imports.php`): one variable per
//! leaf, the PHP env names where the twin has them, the same defaults and ranges. Lists are
//! written as one variable (`IMPORTS_CSV_DELIMITERS=",;"`, `IMPORTS_COMMIT_BACKOFF=10,60,300`).

use std::time::Duration;

use laravel::config::Section;
use package_toolkit_for_rust_laravel::config::Ranged;

use crate::enums::TemplateFormat;
use crate::error::ImportsError;

/// The hard ceiling on data rows an importer may allow.
pub const MAX_ROWS_CEILING: i64 = 100_000;
/// The hard ceiling on columns.
pub const MAX_COLUMNS_CEILING: i64 = 16_384;
/// The hard ceiling on one cell's length.
pub const CELL_LENGTH_CEILING: i64 = 1_048_576;

// One switch per PHP config flag: the twin's settings, one to one.
#[allow(clippy::struct_excessive_bools)]
/// The package's settings, read from the environment.
#[derive(Clone, Debug, Section)]
pub struct ImportsConfig {
    /// Run the package migrations (`IMPORTS_RUN_MIGRATIONS`); off when the host copies them.
    #[env("IMPORTS_RUN_MIGRATIONS", default = true)]
    pub run_migrations: bool,

    /// The owner and actor key type (`IMPORTS_KEY_TYPE`): the type this build stores (`bigint`, or
    /// `uuid` / `ulid` with the `uuid-keys` / `ulid-keys` feature).
    #[env("IMPORTS_KEY_TYPE", default = "bigint")]
    pub key_type: String,

    /// The imported-record key type (`IMPORTS_RECORD_KEY_TYPE`, blank = the key type): the type this
    /// build stores (the `*-record-keys` features pick another than the owners').
    #[env("IMPORTS_RECORD_KEY_TYPE", default = "")]
    pub record_key_type: String,

    /// The package tables' own key type (`IMPORTS_PRIMARY_KEY_TYPE`): the type this build stores
    /// (`bigint`, or `uuid` / `ulid` with the `uuid-ids` / `ulid-ids` feature).
    #[env("IMPORTS_PRIMARY_KEY_TYPE", default = "bigint")]
    pub primary_key_type: String,

    /// The disk uploads are stored on (`IMPORTS_DISK`).
    #[env("IMPORTS_DISK", default = "local")]
    pub disk: String,

    /// The folder on that disk (`IMPORTS_STORAGE_PATH`).
    #[env("IMPORTS_STORAGE_PATH", default = "imports")]
    pub storage_path: String,

    /// How long source files are kept (`IMPORTS_RETENTION`, ISO-8601).
    #[env("IMPORTS_RETENTION", default = "P30D")]
    pub retention: String,

    /// The local temp folder (`IMPORTS_TMP_PATH`, blank = the system temp dir + `roundly-imports`).
    #[env("IMPORTS_TMP_PATH", default = "")]
    pub tmp_path: String,

    /// How old a leftover temp folder must be before `imports:sweep` removes it
    /// (`IMPORTS_TMP_TTL`, ISO-8601).
    #[env("IMPORTS_TMP_TTL", default = "PT6H")]
    pub tmp_ttl: String,

    /// How long finished sessions are kept (`IMPORTS_HISTORY_RETENTION`, ISO-8601; blank = forever).
    #[env("IMPORTS_HISTORY_RETENTION", default = "")]
    pub history_retention: String,

    /// The upload size limit in KB (`IMPORTS_MAX_FILE_SIZE`).
    #[env("IMPORTS_MAX_FILE_SIZE", default = "10240")]
    pub max_file_size: Ranged<1, 2_097_152>,

    /// The data-row limit (`IMPORTS_MAX_ROWS`, at most 100,000).
    #[env("IMPORTS_MAX_ROWS", default = "10000")]
    pub max_rows: Ranged<1, MAX_ROWS_CEILING>,

    /// The column limit (`IMPORTS_MAX_COLUMNS`, at most 16,384).
    #[env("IMPORTS_MAX_COLUMNS", default = "100")]
    pub max_columns: Ranged<1, MAX_COLUMNS_CEILING>,

    /// The longest cell (`IMPORTS_CELL_LENGTH`).
    #[env("IMPORTS_CELL_LENGTH", default = "32767")]
    pub cell_length: Ranged<1, CELL_LENGTH_CEILING>,

    /// The CSV delimiters sniffed, one character each (`IMPORTS_CSV_DELIMITERS`).
    #[env("IMPORTS_CSV_DELIMITERS", default = ",;")]
    pub csv_delimiters: String,

    /// Bytes read to sniff the delimiter (`IMPORTS_CSV_SNIFF_BYTES`).
    #[env("IMPORTS_CSV_SNIFF_BYTES", default = "65536")]
    pub sniff_bytes: Ranged<1024, 1_048_576>,

    /// Drop the `'` a spreadsheet adds before `= + - @` (`IMPORTS_CSV_UNESCAPE_FORMULA_PREFIX`).
    #[env("IMPORTS_CSV_UNESCAPE_FORMULA_PREFIX", default = true)]
    pub unescape_formula_prefix: bool,

    /// The most ZIP entries a workbook may hold (`IMPORTS_XLSX_MAX_ENTRIES`).
    #[env("IMPORTS_XLSX_MAX_ENTRIES", default = "1000")]
    pub xlsx_max_entries: Ranged<1, 100_000>,

    /// Bytes one part may inflate to (`IMPORTS_XLSX_MAX_PART_SIZE`).
    #[env("IMPORTS_XLSX_MAX_PART_SIZE", default = "268435456")]
    pub xlsx_max_part_size: Ranged<1024, { i64::MAX }>,

    /// Bytes every part one read opens may inflate to together (`IMPORTS_XLSX_MAX_INFLATED`).
    #[env("IMPORTS_XLSX_MAX_INFLATED", default = "536870912")]
    pub xlsx_max_inflated: Ranged<1024, { i64::MAX }>,

    /// Empty rows allowed between data rows (`IMPORTS_XLSX_MAX_BLANK_ROWS`).
    #[env("IMPORTS_XLSX_MAX_BLANK_ROWS", default = "10000")]
    pub xlsx_max_blank_rows: Ranged<1, { i64::MAX }>,

    /// Shared-strings bytes kept in memory before the spool goes to disk
    /// (`IMPORTS_XLSX_SHARED_STRINGS_MEMORY`).
    #[env("IMPORTS_XLSX_SHARED_STRINGS_MEMORY", default = "2097152")]
    pub shared_strings_memory: Ranged<1024, { i64::MAX }>,

    /// Accept `.xlsm` workbooks (`IMPORTS_XLSX_ALLOW_MACRO_ENABLED`).
    #[env("IMPORTS_XLSX_ALLOW_MACRO_ENABLED", default = false)]
    pub allow_macro_enabled: bool,

    /// The locales headers are matched in (`IMPORTS_HEADER_LOCALES`).
    #[env("IMPORTS_HEADER_LOCALES", default = "en,sk")]
    pub header_locales: String,

    /// Fuzzy header matching (`IMPORTS_HEADERS_FUZZY`).
    #[env("IMPORTS_HEADERS_FUZZY", default = true)]
    pub fuzzy: bool,

    /// The fuzzy match threshold, 0.5–1.0 (`IMPORTS_HEADERS_FUZZY_THRESHOLD`).
    #[env("IMPORTS_HEADERS_FUZZY_THRESHOLD", default = "0.85")]
    pub fuzzy_threshold: String,

    /// The PHP date formats a date cell may use (`IMPORTS_DATE_FORMATS`, `|`-separated).
    #[env("IMPORTS_DATE_FORMATS", default = "Y-m-d|d.m.Y|j.n.Y|j. n. Y")]
    pub date_formats: String,

    /// The PHP date-time formats (`IMPORTS_DATETIME_FORMATS`, `|`-separated).
    #[env("IMPORTS_DATETIME_FORMATS", default = "Y-m-d H:i:s|Y-m-d H:i|d.m.Y H:i|j.n.Y H:i")]
    pub datetime_formats: String,

    /// The time zone a file's dates are read in (`IMPORTS_TIMEZONE`, blank = UTC, the app's).
    #[env("IMPORTS_TIMEZONE", default = "")]
    pub timezone: String,

    /// Previews up to this many rows run in the request (`IMPORTS_SYNC_THRESHOLD`).
    #[env("IMPORTS_SYNC_THRESHOLD", default = "500")]
    pub sync_threshold: Ranged<0, MAX_ROWS_CEILING>,

    /// Rows a preview window keeps for template detection (`IMPORTS_PREVIEW_WINDOW`).
    #[env("IMPORTS_PREVIEW_WINDOW", default = "500")]
    pub preview_window: Ranged<1, 10_000>,

    /// Rows between progress updates (`IMPORTS_PREVIEW_PROGRESS_EVERY`).
    #[env("IMPORTS_PREVIEW_PROGRESS_EVERY", default = "250")]
    pub progress_every: Ranged<1, 100_000>,

    /// Rows per commit chunk (`IMPORTS_COMMIT_CHUNK_SIZE`).
    #[env("IMPORTS_COMMIT_CHUNK_SIZE", default = "250")]
    pub chunk_size: Ranged<1, 10_000>,

    /// The most chunks one commit has (`IMPORTS_COMMIT_MAX_CHUNKS`).
    #[env("IMPORTS_COMMIT_MAX_CHUNKS", default = "100")]
    pub max_chunks: Ranged<1, 1000>,

    /// Attempts per chunk job (`IMPORTS_COMMIT_TRIES`).
    #[env("IMPORTS_COMMIT_TRIES", default = "3")]
    pub tries: Ranged<1, 100>,

    /// Seconds between attempts (`IMPORTS_COMMIT_BACKOFF`, comma-separated).
    #[env("IMPORTS_COMMIT_BACKOFF", default = "10,60,300")]
    pub backoff: String,

    /// Seconds one chunk job may run (`IMPORTS_COMMIT_TIMEOUT`).
    #[env("IMPORTS_COMMIT_TIMEOUT", default = "600")]
    pub timeout: Ranged<1, 86_400>,

    /// How long an import can be undone (`IMPORTS_UNDO_WINDOW`, ISO-8601).
    #[env("IMPORTS_UNDO_WINDOW", default = "P7D")]
    pub undo_window: String,

    /// When an untouched session expires (`IMPORTS_SESSIONS_EXPIRE_AFTER`).
    #[env("IMPORTS_SESSIONS_EXPIRE_AFTER", default = "P2D")]
    pub expire_after: String,

    /// When a running preview or commit counts as stale (`IMPORTS_SESSIONS_STALE_AFTER`).
    #[env("IMPORTS_SESSIONS_STALE_AFTER", default = "PT30M")]
    pub stale_after: String,

    /// When a stale run is abandoned (`IMPORTS_SESSIONS_ABANDON_AFTER`).
    #[env("IMPORTS_SESSIONS_ABANDON_AFTER", default = "PT6H")]
    pub abandon_after: String,

    /// Run previews and commits on the queue (`IMPORTS_QUEUE_ENABLED`).
    #[env("IMPORTS_QUEUE_ENABLED", default = true)]
    pub queue_enabled: bool,

    /// The queue connection (`IMPORTS_QUEUE_CONNECTION`, blank = the default).
    #[env("IMPORTS_QUEUE_CONNECTION", default = "")]
    pub queue_connection: String,

    /// The queue name (`IMPORTS_QUEUE_NAME`, blank = the default).
    #[env("IMPORTS_QUEUE_NAME", default = "")]
    pub queue_name: String,

    /// The most files one batch may hold (`IMPORTS_FILES_MAX_FILES`).
    #[env("IMPORTS_FILES_MAX_FILES", default = "500")]
    pub max_files: Ranged<1, 100_000>,

    /// Bytes an archive may unpack to (`IMPORTS_FILES_MAX_UNCOMPRESSED`).
    #[env("IMPORTS_FILES_MAX_UNCOMPRESSED", default = "1073741824")]
    pub max_uncompressed: Ranged<1024, { i64::MAX }>,

    /// The highest compression ratio accepted (`IMPORTS_FILES_MAX_RATIO`).
    #[env("IMPORTS_FILES_MAX_RATIO", default = "100")]
    pub max_ratio: Ranged<1, 100_000>,

    /// Entries below this size skip the ratio check (`IMPORTS_FILES_RATIO_MIN_SIZE`).
    #[env("IMPORTS_FILES_RATIO_MIN_SIZE", default = "1048576")]
    pub ratio_min_size: Ranged<0, { i64::MAX }>,

    /// One file's size limit in KB (`IMPORTS_FILES_MAX_FILE_SIZE`).
    #[env("IMPORTS_FILES_MAX_FILE_SIZE", default = "51200")]
    pub max_file_size_files: Ranged<1, { i64::MAX }>,

    /// An archive's size limit in KB (`IMPORTS_FILES_MAX_ARCHIVE_SIZE`).
    #[env("IMPORTS_FILES_MAX_ARCHIVE_SIZE", default = "1048576")]
    pub max_archive_size: Ranged<1, { i64::MAX }>,

    /// Archive entries skipped (`IMPORTS_FILES_IGNORE`, `|`-separated `fnmatch` patterns).
    #[env("IMPORTS_FILES_IGNORE", default = "__MACOSX/*|*.DS_Store|Thumbs.db|desktop.ini")]
    pub files_ignore: String,

    /// The template format offered by default (`IMPORTS_TEMPLATES_DEFAULT_FORMAT`).
    #[env("IMPORTS_TEMPLATES_DEFAULT_FORMAT", default = "xlsx")]
    pub template_default_format: String,

    /// Templates carry an example row (`IMPORTS_TEMPLATES_EXAMPLE_ROW`).
    #[env("IMPORTS_TEMPLATES_EXAMPLE_ROW", default = true)]
    pub template_example_row: bool,

    /// CSV templates carry a hint row (`IMPORTS_TEMPLATES_HINT_ROW_CSV`).
    #[env("IMPORTS_TEMPLATES_HINT_ROW_CSV", default = true)]
    pub hint_row_csv: bool,

    /// XLSX templates carry a hint row (`IMPORTS_TEMPLATES_HINT_ROW_XLSX`).
    #[env("IMPORTS_TEMPLATES_HINT_ROW_XLSX", default = false)]
    pub hint_row_xlsx: bool,

    /// XLSX templates carry dropdowns and input messages (`IMPORTS_TEMPLATES_DATA_VALIDATION`).
    #[env("IMPORTS_TEMPLATES_DATA_VALIDATION", default = true)]
    pub data_validation: bool,

    /// The CSV template delimiter per locale (`IMPORTS_TEMPLATES_CSV_DELIMITER`, `locale=char`
    /// pairs separated by spaces, with a `default`).
    #[env("IMPORTS_TEMPLATES_CSV_DELIMITER", default = "default=, sk=;")]
    pub csv_template_delimiter: String,

    /// CSV templates start with a UTF-8 BOM (`IMPORTS_TEMPLATES_CSV_BOM`).
    #[env("IMPORTS_TEMPLATES_CSV_BOM", default = true)]
    pub csv_bom: bool,

    /// Saved mappings (`IMPORTS_MAPPINGS_ENABLED`).
    #[env("IMPORTS_MAPPINGS_ENABLED", default = true)]
    pub mappings_enabled: bool,

    /// Saved mappings per owner and importer (`IMPORTS_MAPPINGS_MAX_PER_IMPORTER`).
    #[env("IMPORTS_MAPPINGS_MAX_PER_IMPORTER", default = "20")]
    pub mappings_max_per_importer: Ranged<1, 1000>,

    /// Bytes the saved mappings of one owner and importer may take (`IMPORTS_MAPPINGS_MAX_BYTES`).
    #[env("IMPORTS_MAPPINGS_MAX_BYTES", default = "60000")]
    pub mappings_max_bytes: Ranged<1024, 16_000_000>,

    /// The cache store of the saved-mappings lock (`IMPORTS_LOCK_STORE`, blank = the default).
    #[env("IMPORTS_LOCK_STORE", default = "")]
    pub lock_store: String,

    /// The opt-in JSON API (`IMPORTS_ROUTES`, `on`/`off`).
    #[env("IMPORTS_ROUTES", default = "off")]
    pub routes: String,

    /// The JSON API's path prefix (`IMPORTS_ROUTES_PREFIX`).
    #[env("IMPORTS_ROUTES_PREFIX", default = "api/imports")]
    pub routes_prefix: String,

    /// Uploads per minute per user (per IP without one) through the API; 0 = no limit
    /// (`IMPORTS_UPLOAD_LIMIT`).
    #[env("IMPORTS_UPLOAD_LIMIT", default = "10")]
    pub upload_limit: Ranged<0, 10_000>,
}

/// A strict ISO-8601 duration (`P7D`, `PT6H`, `P1Y2M`), measured in seconds from 2000-01-01 UTC so
/// months and years have a definite length (the twin's `Durations::seconds`).
#[must_use]
pub fn iso_duration(value: &str) -> Option<Duration> {
    let rest = value.strip_prefix('P')?;
    if rest.is_empty() {
        return None;
    }
    let (date_part, time_part) = match rest.split_once('T') {
        Some((date_part, time_part)) => {
            if time_part.is_empty() || !time_part.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            (date_part, Some(time_part))
        }
        None => (rest, None),
    };
    let take = |part: &str, units: &[char]| -> Option<Vec<i64>> {
        let mut values = vec![0_i64; units.len()];
        let mut number = String::new();
        let mut next_unit = 0;
        for character in part.chars() {
            if character.is_ascii_digit() {
                number.push(character);
                continue;
            }
            let position = units.iter().position(|unit| *unit == character)?;
            if position < next_unit || number.is_empty() {
                return None;
            }
            values[position] = number.parse().ok()?;
            number.clear();
            next_unit = position + 1;
        }
        number.is_empty().then_some(values)
    };
    let date_values = take(date_part, &['Y', 'M', 'W', 'D'])?;
    let time_values = match time_part {
        Some(part) => take(part, &['H', 'M', 'S'])?,
        None => vec![0, 0, 0],
    };
    let span = jiff::Span::new()
        .try_years(date_values[0])
        .ok()?
        .try_months(date_values[1])
        .ok()?
        .try_weeks(date_values[2])
        .ok()?
        .try_days(date_values[3])
        .ok()?
        .try_hours(time_values[0])
        .ok()?
        .try_minutes(time_values[1])
        .ok()?
        .try_seconds(time_values[2])
        .ok()?;
    let from = jiff::Timestamp::from_second(946_684_800)
        .ok()?
        .to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let to = from.checked_add(span).ok()?;
    let seconds = to.timestamp().as_second() - from.timestamp().as_second();
    u64::try_from(seconds)
        .ok()
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
}

fn duration_of(key: &str, value: &str, default: &str) -> Result<Duration, ImportsError> {
    let value = if value.trim().is_empty() { default } else { value };
    iso_duration(value).ok_or_else(|| ImportsError::invalid_duration(key, value))
}

impl ImportsConfig {
    /// The current settings. Outside an application (no config loaded) the defaults.
    #[must_use]
    pub fn current() -> Self {
        if laravel::context::Context::current().is_none() {
            return Self::defaults();
        }
        laravel::config().section::<Self>().clone()
    }

    /// The settings with every default, for code that runs outside an application.
    #[must_use]
    pub fn defaults() -> Self {
        Self {
            run_migrations: true,
            key_type: "bigint".to_owned(),
            record_key_type: String::new(),
            primary_key_type: "bigint".to_owned(),
            disk: "local".to_owned(),
            storage_path: "imports".to_owned(),
            retention: "P30D".to_owned(),
            tmp_path: String::new(),
            tmp_ttl: "PT6H".to_owned(),
            history_retention: String::new(),
            max_file_size: Ranged::from(10_240),
            max_rows: Ranged::from(10_000),
            max_columns: Ranged::from(100),
            cell_length: Ranged::from(32_767),
            csv_delimiters: ",;".to_owned(),
            sniff_bytes: Ranged::from(65_536),
            unescape_formula_prefix: true,
            xlsx_max_entries: Ranged::from(1000),
            xlsx_max_part_size: Ranged::from(268_435_456),
            xlsx_max_inflated: Ranged::from(536_870_912),
            xlsx_max_blank_rows: Ranged::from(10_000),
            shared_strings_memory: Ranged::from(2_097_152),
            allow_macro_enabled: false,
            header_locales: "en,sk".to_owned(),
            fuzzy: true,
            fuzzy_threshold: "0.85".to_owned(),
            date_formats: "Y-m-d|d.m.Y|j.n.Y|j. n. Y".to_owned(),
            datetime_formats: "Y-m-d H:i:s|Y-m-d H:i|d.m.Y H:i|j.n.Y H:i".to_owned(),
            timezone: String::new(),
            sync_threshold: Ranged::from(500),
            preview_window: Ranged::from(500),
            progress_every: Ranged::from(250),
            chunk_size: Ranged::from(250),
            max_chunks: Ranged::from(100),
            tries: Ranged::from(3),
            backoff: "10,60,300".to_owned(),
            timeout: Ranged::from(600),
            undo_window: "P7D".to_owned(),
            expire_after: "P2D".to_owned(),
            stale_after: "PT30M".to_owned(),
            abandon_after: "PT6H".to_owned(),
            queue_enabled: true,
            queue_connection: String::new(),
            queue_name: String::new(),
            max_files: Ranged::from(500),
            max_uncompressed: Ranged::from(1_073_741_824),
            max_ratio: Ranged::from(100),
            ratio_min_size: Ranged::from(1_048_576),
            max_file_size_files: Ranged::from(51_200),
            max_archive_size: Ranged::from(1_048_576),
            files_ignore: "__MACOSX/*|*.DS_Store|Thumbs.db|desktop.ini".to_owned(),
            template_default_format: "xlsx".to_owned(),
            template_example_row: true,
            hint_row_csv: true,
            hint_row_xlsx: false,
            data_validation: true,
            csv_template_delimiter: "default=, sk=;".to_owned(),
            csv_bom: true,
            mappings_enabled: true,
            mappings_max_per_importer: Ranged::from(20),
            mappings_max_bytes: Ranged::from(60_000),
            lock_store: String::new(),
            routes: "off".to_owned(),
            routes_prefix: "api/imports".to_owned(),
            upload_limit: Ranged::from(10),
        }
    }

    /// Checks what the environment parser can't, naming the setting (the twin's strict readers).
    ///
    /// # Errors
    ///
    /// [`ImportsError::InvalidConfiguration`].
    pub fn validate(&self) -> Result<(), ImportsError> {
        let owners = key_type(
            "IMPORTS_KEY_TYPE",
            &self.key_type,
            "bigint",
            crate::host_key_type(),
            "keys",
        )?;
        key_type(
            "IMPORTS_RECORD_KEY_TYPE",
            &self.record_key_type,
            owners,
            crate::record_key_type(),
            "record-keys",
        )?;
        key_type(
            "IMPORTS_PRIMARY_KEY_TYPE",
            &self.primary_key_type,
            "bigint",
            crate::primary_key_type(),
            "ids",
        )?;
        self.retention()?;
        self.tmp_ttl()?;
        self.history_retention()?;
        self.undo_window()?;
        self.expire_after()?;
        self.stale_after()?;
        self.abandon_after()?;
        self.fuzzy_threshold()?;
        self.csv_delimiters()?;
        self.backoff()?;
        self.timezone()?;
        self.template_default_format()?;
        self.csv_template_delimiter("default")?;
        if !matches!(self.routes.trim(), "on" | "off" | "") {
            return Err(ImportsError::invalid_value("IMPORTS_ROUTES", "on or off"));
        }
        if self.date_formats().is_empty() || self.datetime_formats().is_empty() {
            return Err(ImportsError::invalid_value(
                "IMPORTS_DATE_FORMATS",
                "a list of PHP date formats",
            ));
        }
        Ok(())
    }

    /// `IMPORTS_RETENTION`.
    pub fn retention(&self) -> Result<Duration, ImportsError> {
        duration_of("IMPORTS_RETENTION", &self.retention, "P30D")
    }

    /// `IMPORTS_TMP_TTL`.
    pub fn tmp_ttl(&self) -> Result<Duration, ImportsError> {
        duration_of("IMPORTS_TMP_TTL", &self.tmp_ttl, "PT6H")
    }

    /// `IMPORTS_HISTORY_RETENTION` (`None` = keep forever).
    pub fn history_retention(&self) -> Result<Option<Duration>, ImportsError> {
        if self.history_retention.trim().is_empty() {
            return Ok(None);
        }
        duration_of("IMPORTS_HISTORY_RETENTION", &self.history_retention, "P365D").map(Some)
    }

    /// `IMPORTS_UNDO_WINDOW`.
    pub fn undo_window(&self) -> Result<Duration, ImportsError> {
        duration_of("IMPORTS_UNDO_WINDOW", &self.undo_window, "P7D")
    }

    /// `IMPORTS_SESSIONS_EXPIRE_AFTER`.
    pub fn expire_after(&self) -> Result<Duration, ImportsError> {
        duration_of("IMPORTS_SESSIONS_EXPIRE_AFTER", &self.expire_after, "P2D")
    }

    /// `IMPORTS_SESSIONS_STALE_AFTER`.
    pub fn stale_after(&self) -> Result<Duration, ImportsError> {
        duration_of("IMPORTS_SESSIONS_STALE_AFTER", &self.stale_after, "PT30M")
    }

    /// `IMPORTS_SESSIONS_ABANDON_AFTER`.
    pub fn abandon_after(&self) -> Result<Duration, ImportsError> {
        duration_of("IMPORTS_SESSIONS_ABANDON_AFTER", &self.abandon_after, "PT6H")
    }

    /// `IMPORTS_HEADERS_FUZZY_THRESHOLD`, 0.5–1.0.
    pub fn fuzzy_threshold(&self) -> Result<f64, ImportsError> {
        self.fuzzy_threshold
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| (0.5..=1.0).contains(value))
            .ok_or_else(|| ImportsError::invalid_value("IMPORTS_HEADERS_FUZZY_THRESHOLD", "a number from 0.5 to 1"))
    }

    /// `IMPORTS_CSV_DELIMITERS`: each character one candidate.
    pub fn csv_delimiters(&self) -> Result<Vec<u8>, ImportsError> {
        let delimiters: Vec<u8> = self.csv_delimiters.bytes().collect();
        if delimiters.is_empty()
            || !self.csv_delimiters.is_ascii()
            || delimiters
                .iter()
                .any(|byte| *byte == b'"' || *byte == b'\n' || *byte == b'\r')
        {
            return Err(ImportsError::invalid_value(
                "IMPORTS_CSV_DELIMITERS",
                "a list of one-character delimiters",
            ));
        }
        Ok(delimiters)
    }

    /// `IMPORTS_COMMIT_BACKOFF`, in seconds per attempt.
    pub fn backoff(&self) -> Result<Vec<u64>, ImportsError> {
        if self.backoff.trim().is_empty() {
            return Ok(vec![10, 60, 300]);
        }
        self.backoff
            .split(',')
            .map(|value| value.trim().parse::<u64>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ImportsError::invalid_value("IMPORTS_COMMIT_BACKOFF", "a list of non-negative seconds"))
    }

    /// The session time zone: `IMPORTS_TIMEZONE`, else UTC (Laravel Rust's only app time zone).
    pub fn timezone(&self) -> Result<jiff::tz::TimeZone, ImportsError> {
        let name = self.timezone.trim();
        if name.is_empty() {
            return Ok(jiff::tz::TimeZone::UTC);
        }
        // PHP checks `timezone_identifiers_list()` + `UTC`: no backward-compatible links.
        if !package_toolkit_for_rust_laravel::timezone::is_valid(name) {
            return Err(ImportsError::invalid_value("IMPORTS_TIMEZONE", "a timezone identifier"));
        }
        jiff::tz::TimeZone::get(name)
            .map_err(|_| ImportsError::invalid_value("IMPORTS_TIMEZONE", "a timezone identifier"))
    }

    /// The session time zone's name.
    #[must_use]
    pub fn timezone_name(&self) -> String {
        let name = self.timezone.trim();
        if name.is_empty() {
            "UTC".to_owned()
        } else {
            name.to_owned()
        }
    }

    /// `IMPORTS_TEMPLATES_DEFAULT_FORMAT`.
    pub fn template_default_format(&self) -> Result<TemplateFormat, ImportsError> {
        TemplateFormat::from_value(self.template_default_format.trim())
            .ok_or_else(|| ImportsError::invalid_value("IMPORTS_TEMPLATES_DEFAULT_FORMAT", "csv or xlsx"))
    }

    /// The CSV template delimiter for a locale.
    pub fn csv_template_delimiter(&self, locale: &str) -> Result<u8, ImportsError> {
        let invalid = || {
            ImportsError::invalid_value(
                "IMPORTS_TEMPLATES_CSV_DELIMITER",
                "a map of locale=delimiter pairs with a `default` entry",
            )
        };
        if self.csv_template_delimiter.trim().is_empty() {
            return Ok(if locale == "sk" { b';' } else { b',' });
        }
        let mut found = None;
        let mut default = None;
        for pair in self.csv_template_delimiter.split_whitespace() {
            let (name, delimiter) = pair.split_once('=').ok_or_else(invalid)?;
            let delimiter = match delimiter.as_bytes() {
                [byte] => *byte,
                _ => return Err(invalid()),
            };
            if name == locale {
                found = Some(delimiter);
            }
            if name == "default" {
                default = Some(delimiter);
            }
        }
        Ok(found.or(default).unwrap_or(b','))
    }

    /// Whether a template format carries the hint row.
    #[must_use]
    pub fn hint_row(&self, format: TemplateFormat) -> bool {
        match format {
            TemplateFormat::Csv => self.hint_row_csv,
            TemplateFormat::Xlsx => self.hint_row_xlsx,
        }
    }

    /// `IMPORTS_HEADER_LOCALES`.
    #[must_use]
    pub fn header_locales(&self) -> Vec<String> {
        self.header_locales
            .split(',')
            .map(str::trim)
            .filter(|locale| !locale.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// `IMPORTS_DATE_FORMATS`.
    #[must_use]
    pub fn date_formats(&self) -> Vec<String> {
        Self::formats(&self.date_formats)
    }

    /// `IMPORTS_DATETIME_FORMATS`.
    #[must_use]
    pub fn datetime_formats(&self) -> Vec<String> {
        Self::formats(&self.datetime_formats)
    }

    fn formats(value: &str) -> Vec<String> {
        value
            .split('|')
            .filter(|format| !format.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// `IMPORTS_FILES_IGNORE`.
    #[must_use]
    pub fn files_ignore(&self) -> Vec<String> {
        self.files_ignore
            .split('|')
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The local temp folder.
    #[must_use]
    pub fn tmp_path(&self) -> std::path::PathBuf {
        let path = self.tmp_path.trim();
        if path.is_empty() {
            std::env::temp_dir().join("roundly-imports")
        } else {
            std::path::PathBuf::from(path.trim_end_matches(['/', '\\']))
        }
    }

    /// The folder on the disk, without surrounding slashes.
    #[must_use]
    pub fn storage_path(&self) -> String {
        self.storage_path.trim_matches('/').to_owned()
    }

    /// Whether the JSON API is on.
    #[must_use]
    pub fn routes_enabled(&self) -> bool {
        self.routes.trim() == "on"
    }

    /// The JSON API prefix, without surrounding slashes.
    #[must_use]
    pub fn routes_prefix(&self) -> String {
        self.routes_prefix.trim_matches('/').to_owned()
    }

    /// The queue connection, when set.
    #[must_use]
    pub fn queue_connection(&self) -> Option<String> {
        Some(self.queue_connection.trim().to_owned()).filter(|value| !value.is_empty())
    }

    /// The queue name, when set.
    #[must_use]
    pub fn queue_name(&self) -> Option<String> {
        Some(self.queue_name.trim().to_owned()).filter(|value| !value.is_empty())
    }

    /// The lock store, when set.
    #[must_use]
    pub fn lock_store(&self) -> Option<String> {
        Some(self.lock_store.trim().to_owned()).filter(|value| !value.is_empty())
    }

    /// The default limits.
    #[must_use]
    pub fn limits(&self) -> crate::definition::Limits {
        crate::definition::Limits {
            file_size_kb: u64::try_from(self.max_file_size.get()).unwrap_or(1),
            rows: u64::try_from(self.max_rows.get()).unwrap_or(1),
            columns: u64::try_from(self.max_columns.get()).unwrap_or(1),
            cell_length: u64::try_from(self.cell_length.get()).unwrap_or(1),
        }
    }
}

/// A key-type setting (PHP `KeyType::fromConfig`: trimmed, any case, blank = `blank`), which must be
/// the type this build stores; the type it names.
fn key_type(
    name: &str,
    value: &str,
    blank: &'static str,
    built: &'static str,
    axis: &str,
) -> Result<&'static str, ImportsError> {
    let named = match value.trim().to_ascii_lowercase().as_str() {
        "" => blank,
        "bigint" => "bigint",
        "uuid" => "uuid",
        "ulid" => "ulid",
        _ => return Err(ImportsError::invalid_value(name, "one of bigint, uuid or ulid")),
    };
    if named == built {
        return Ok(named);
    }
    let feature = if named == "bigint" && axis != "record-keys" {
        format!("turn the `uuid-{axis}` / `ulid-{axis}` feature off")
    } else {
        format!("enable the `{named}-{axis}` feature")
    };
    Err(ImportsError::invalid_value(
        name,
        &format!("\"{built}\", the key type this build stores, or {feature} for {named}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_durations_are_strict() {
        assert_eq!(iso_duration("P7D"), Some(Duration::from_hours(168)));
        assert_eq!(iso_duration("PT6H"), Some(Duration::from_hours(6)));
        assert_eq!(iso_duration("PT30M"), Some(Duration::from_mins(30)));
        assert_eq!(iso_duration("P1M"), Some(Duration::from_hours(744)));
        assert_eq!(iso_duration("P1Y"), Some(Duration::from_hours(8784)));
        for bad in ["", "P", "PT", "7D", "P7", "PD", "P0D", "PT6", "P1DT", "P1D2Y", "p7d"] {
            assert_eq!(iso_duration(bad), None, "{bad}");
        }
    }

    /// Q38: `IMPORTS_TIMEZONE` takes PHP's `timezone_identifiers_list()` and `UTC` only, spelled
    /// exactly: no backward-compatible links, no other case.
    #[test]
    fn the_timezone_takes_php_identifiers_only() {
        let zone = |name: &str| {
            let mut config = ImportsConfig::defaults();
            config.timezone = name.to_owned();
            config.timezone().is_ok()
        };
        for valid in ["", "UTC", "Europe/Bratislava", "America/New_York"] {
            assert!(zone(valid), "{valid}");
        }
        for invalid in [
            "US/Eastern",
            "Etc/UTC",
            "Europe/Kiev",
            "europe/bratislava",
            "Mars/Olympus",
            "+01:00",
        ] {
            assert!(!zone(invalid), "{invalid}");
        }
    }

    #[test]
    fn the_defaults_are_valid() {
        // The defaults name `bigint`: they validate in the integer build only.
        assert_eq!(
            ImportsConfig::defaults().validate().is_ok(),
            crate::host_key_type() == "bigint" && crate::primary_key_type() == "bigint"
        );
        assert_eq!(ImportsConfig::defaults().csv_template_delimiter("sk").ok(), Some(b';'));
        assert_eq!(ImportsConfig::defaults().csv_template_delimiter("en").ok(), Some(b','));
    }
}
