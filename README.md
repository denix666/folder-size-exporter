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


#### Grafana dashboard example:
![img](screenshots/grafana_example.png "Grafana example")


## How-to compile:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --target x86_64-unknown-linux-musl --release
```
