# Changelog

All notable changes to `imports-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## 0.2.0 - 2026-12-17

### Changed

- Builds on Laravel Rust 0.4 (`laravel-rust = "0.4"`), with `package-toolkit-for-rust-laravel`,
  `options-for-rust-laravel`, `enums-for-rust-laravel` and `crypto-for-rust-laravel` 0.2.
- **Breaking:** with a ULID feature (`ulid-keys`, `ulid-record-keys`, `ulid-ids`), `HostKey`,
  `RecordKey` and `ImportId` are `laravel::str::Ulid` instead of the toolkit's removed `LowerUlid`,
  and `ImportKey` is implemented for it. Keys still bind and store lower case; upper- and mixed-case
  spellings still name nothing (`SessionNotFound`, a 404), although `Ulid` itself now parses mixed
  case.

### Fixed

- Generated ULID names are upper case again, as PHP's `Str::ulid()` prints them: `ImportFile::store_on`
  file names, `SpreadsheetFactory` files, `Template::to_temporary_file` and the temp operation
  directories (Laravel Rust 0.4's `Ulid` prints lower case). The temp directories now match the
  `imports:sweep` pattern again, so a crashed worker's leftovers are swept.

## 0.1.0 - 2026-12-16

### Changed

- Builds on Laravel Rust 0.3 (`laravel-rust = "0.3"`); migrations take 0.3's `Transaction`, and
  `support::tx` tells retryable database errors from 0.3's `DatabaseError`.
- The ZIP layer's CRC-32 comes from `crc32fast` (in Laravel Rust 0.3's tree) instead of `crc`.
- With `ulid-keys`, `ulid-record-keys` or `ulid-ids`, `HostKey` / `RecordKey` / `ImportId` are the
  toolkit's `LowerUlid`: ULIDs bind, store and print lower case, as PHP's `HasUlids` writes them, so
  rows a PHP app wrote match and keyset walks over them move. An upper-case ULID is refused, and
  `ImportKey` no longer requires `Default` (`ImportKey::unmatched()` instead) (breaking).
- `IMPORTS_TIMEZONE` takes `UTC` and PHP's `timezone_identifiers_list()` names only (the toolkit's
  `timezone::is_valid`), as the twin's `ImportsConfig::timezone()`: a backward-compatible link
  (`US/Eastern`) or another case no longer boots.

### Added

- UUID and ULID keys, the PHP twin's three key-type settings as features: `uuid-keys` / `ulid-keys`
  (owners and actors; forwarded to `options-for-rust-laravel`), `{bigint,uuid,ulid}-record-keys`
  and `uuid-ids` / `ulid-ids` (the package tables). Each `IMPORTS_*KEY_TYPE` must name the built
  type. `HostKey`, `RecordKey`, `ImportId`, `ImportKey`, `ImportRow::reference_key` and
  `Record::key_as` / `record_key` are public; `ImportContext::owner_id()` returns `HostKey`.
- `ModelRef`, `RefKey`, `RenderReference` and `async_trait` re-exported at the crate root.
- The Rust twin of `imports-for-laravel` 1.3.0: importers of sheet rows and of files, fields with
  Laravel's string rules, natural and in-file keys, references and ownership.
- CSV and XLSX readers (BOM, `sep=`, delimiter sniffing, `fgetcsv` semantics, shared strings, styles,
  1900/1904 dates) behind a hardened ZIP and XML layer: bounded entries, inflated bytes and rows,
  zip-slip names refused, no DTD.
- The public `XlsxWriter`, `SheetLayout` and `InputMessage`, `imports().xlsx(..)`: formula-safe text
  cells, formats, dropdowns, prompts and hidden sheets; parts byte-identical to the PHP twin's.
- Templates, mapping suggestions and saved mappings, a validated preview (inline or queued), queued
  commits in a job batch, cancel, resume and undo, error reports.
- `ImportsApi` + `ImportsManager` + the `imports()` helper, owner handles, `ImportsFake`,
  `HasImportSource`, 19 events, the opt-in JSON API, and the `imports:*` commands.

### Fixed

- The README importer example imports what it uses.
- An undo whose job batch cannot be queued fails at once (`dispatch_failed`) instead of staying rolling back until the sweep.
- A file-batch preview writes under the session lock and refuses a session a commit took meanwhile, instead of setting it back to previewed.
- `ImportsFake` records an operation only when the call succeeded, like the PHP fake.
- A failed or cancelled file batch resumes again: its entries directory no longer counts as a pruned file.
- `imports()` and the container lookups return an error outside an application instead of
  panicking; key checks use the toolkit's canonical parser.
