# folder-size-exporter
Folders size exporter written in Rust. This tool exports the defined folders size in an exposed prometheus metrics format.

## Installation steps:

Precompiled binary can be found here: https://github.com/denix666/folder-size-exporter/releases


Download, extract and place it under __/usr/local/bin/folder-size-exporter__


Create the configuration file: __/etc/folder-size-exporter/config.json__
```json
{
    "bind": "0.0.0.0",
    "port": 9978,
    "metrics_path": "/metrics",
    "loop_interval": 60,
    "max_entries_per_second": 1000,
    "recursive": true,
    "max_depth": 1,
    "exclude_root": true,
    "folders": [
        "/path/to/folder1",
        "/path/to/folder2"
    ],
    "skip": [
        "**/*test",
        "**/lost+found",
        "/path/to/folder2/skip_this"
    ]
}
```

Create systemd unit: __/etc/systemd/system/folder-size-exporter.service__
```shell
[Unit]
Description=Folder size exporter
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
ExecStart=/usr/local/bin/folder-size-exporter

[Install]
WantedBy=multi-user.target
```

Enable and start the daemon:
```shell
systemctl enable folder-size-exporter.service --now
```

Open and check in browser the metrics exposed: http://127.0.0.1:9978/metrics

## Scanning and configuration

The scanner makes one depth-first pass through each directory tree and adds child
sizes to their parents. Nested or duplicate paths in `folders` share a traversal.
One worker performs all scanning; HTTP requests read an in-memory snapshot and do
not start scans or access the scanned filesystem.

| Option | Default | Meaning |
| --- | --- | --- |
| `bind` | `127.0.0.1` | IPv4 listen address. |
| `port` | `9978` | HTTP port. |
| `metrics_path` | `/metrics` | Static HTTP endpoint path. |
| `folders` | Required, non-empty | Directory roots. Absolute paths are recommended; relative paths resolve against the working directory. `..` components are rejected. |
| `recursive` | `false` | Publish metrics for descendant directories. Sizes always include deeper descendants. |
| `max_depth` | `1` | Maximum metric depth relative to each root. Root depth is zero. This does not limit size calculation depth. |
| `exclude_root` | `false` | Hide all explicitly configured roots' own metrics. Their contents still contribute to other selected ancestors. |
| `skip` | `[]` | Glob patterns matched against full absolute paths at every depth. |
| `loop_interval` | `60` | Positive pause in seconds after each completed scan. Start-to-start time is scan duration plus this pause. |
| `max_entries_per_second` | `0` | Approximate processing rate for directory entries; zero disables throttling. |
| `debug` | `false` | Log a summary after every scan. Errors are always logged, with at most ten detailed samples per scan. |

For namespace and PVC metrics under `/vol/KUB`, use `recursive: true`,
`max_depth: 2`, and `exclude_root: true`. Both levels include all files below them,
but each entry is visited only once. To publish only a root's total, use
`recursive: false` and `exclude_root: false`.

### Exclusions

**`skip` excludes matching paths from both metrics and all ancestor totals.**
Matching directories are never entered, including below `max_depth`. An explicitly
configured root under an excluded ancestor is also excluded.

For example, `"**/cache"` excludes `/vol/KUB/team/pvc/cache`, hides its metric,
and removes its contents from the totals for `pvc`, `team`, and `/vol/KUB`.
Matching non-directory entries are excluded too. Patterns use the
[`glob` crate syntax](https://docs.rs/glob/latest/glob/struct.Pattern.html).

### Controlling load

The example starts with `max_entries_per_second: 1000`; tune this using scan
duration and the server's I/O measurements. The limiter processes small batches
of at most 100 entries, accounting for time spent on filesystem operations.
It does not accumulate burst credits while scanning is slow. Skipped entries
also consume the budget, but their descendants do not.

This is an entry-processing limit, not a strict IOPS or byte-rate limit: directory
read-ahead and the kernel cache affect physical I/O. Increasing `loop_interval`
reduces scan frequency, not the intensity of an individual scan.

### Size semantics and errors

`folder_size` reports the sum of logical lengths of non-directory entries, in
bytes. Directory metadata space is excluded. Sparse files contribute their
logical length; hard links are counted per directory entry. Symbolic links
contribute the link's own length and are not followed; symbolic links used as
configured roots are reported as scan errors. Mounted directories are traversed.
The scanner keeps one directory iterator per traversal depth, so exceptionally
deep trees can encounter the process's open-file limit.

Scanning a live filesystem is not a point-in-time snapshot. Entries removed
during traversal are ignored and counted separately. Missing configured roots,
permission errors, and other I/O errors mark the affected directory and its
ancestors as incomplete. Their `folder_size` series are omitted from the next
snapshot instead of publishing a partial value or zero. Successfully scanned
sibling directories remain available.

Missing or malformed configuration, unknown fields, invalid glob patterns, and
configurations selecting no metrics cause startup to fail with an explicit error.
A scan worker panic or unexpected termination causes the process to exit with a
nonzero status instead of serving stale metrics indefinitely.

## Metrics

| Metric | Labels | Meaning |
| --- | --- | --- |
| `folder_size` | `host`, `folder` | Last completed scan's logical size in bytes, for complete directories only. |
| `folder_scan_success` | `host`, `folder` | `1` for a complete directory, `0` for an incomplete directory. Skipped directories have no series. |
| `folder_scan_in_progress` | `host` | Whether a scan is running. |
| `folder_scan_duration_seconds` | `host` | Last scan duration, including throttling. |
| `folder_scan_last_success_timestamp_seconds` | `host` | Last scan completion without I/O errors; zero until the first success. |
| `folder_scan_errors_total` | `host` | Cumulative filesystem errors, excluding entries removed during traversal. |
| `folder_scan_entries_total` | `host` | Cumulative visited entries, including skipped entries. |
| `folder_scan_disappeared_entries_total` | `host` | Cumulative entries removed during traversal. |

Counters are updated at scan completion and reset when the process restarts.
During a scan, the previous completed snapshot remains available while
`folder_scan_in_progress` is `1`. Before the first completed scan only scanner
status metrics are exposed. HTTP `200` indicates endpoint availability; use
the success timestamp and error metrics to check data freshness and completeness.

### Migration from 2.0.0

- `folder_size` and its labels retain their names.
- Excluded nested paths now reduce parent totals as well as hiding their own metrics.
- Omitted `recursive` and `exclude_root` fields default to `false`, preserving 2.0.0 JSON configuration behavior: publish each configured root's total size without separate descendant metrics.
- Metrics are stored in memory. `/tmp/folder-size-exporter.tmp` is no longer used.
- Invalid configurations fail explicitly instead of silently using defaults.


#### Grafana dashboard example:
![img](screenshots/grafana_example.png "Grafana example")


## How-to compile:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --target x86_64-unknown-linux-musl --release
```

## Development checks

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests create isolated temporary directories and remove only their own fixtures.
Run them as an unprivileged user to exercise the permission-error test.
