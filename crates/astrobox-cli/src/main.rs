use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use astrobox_ipc::{Client, default_socket_path};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(name = "astroboxctl", version, about = "AstroBox headless controller")]
struct Cli {
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    Device {
        #[command(subcommand)]
        command: DeviceCommand,
    },
    Install(InstallArgs),
    Queue {
        #[command(subcommand)]
        command: QueueCommand,
    },
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    Events {
        #[arg(long, default_value_t = false)]
        follow: bool,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
}

#[derive(Subcommand)]
enum DaemonCommand {
    Info,
}

#[derive(Subcommand)]
enum DeviceCommand {
    Add(AddArgs),
    Remove {
        device: String,
    },
    Forget {
        device: String,
    },
    List,
    Info {
        device: Option<String>,
    },
    Default {
        device: String,
    },
    Scan {
        #[arg(long, default_value_t = 8)]
        seconds: u64,
        #[arg(long, default_value = "auto")]
        transport: String,
    },
    Connect {
        device: Option<String>,
        #[arg(long)]
        last: bool,
        #[arg(long)]
        saved: bool,
        #[arg(long, default_value_t = 0)]
        retry: u64,
    },
    Disconnect {
        device: Option<String>,
        #[arg(long)]
        all: bool,
    },
    Apps {
        device: Option<String>,
    },
    App {
        #[command(subcommand)]
        command: AppCommand,
    },
}

#[derive(Subcommand)]
enum AppCommand {
    Open {
        package: String,
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        page: Option<String>,
    },
    Remove {
        package: String,
        #[arg(long)]
        device: Option<String>,
    },
}

#[derive(Args)]
struct AddArgs {
    #[arg(long)]
    address: String,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    id: Option<String>,
    #[arg(long)]
    driver: Option<String>,
    #[arg(long)]
    transport: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    auto_connect: Option<bool>,
    #[arg(long)]
    sar_version: Option<u32>,
    #[arg(long)]
    channels: Option<String>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    force_android: Option<bool>,
    #[arg(long)]
    mtu: Option<u16>,
    #[arg(long)]
    authkey_stdin: bool,
}

#[derive(Args)]
struct InstallArgs {
    path: PathBuf,
    #[arg(long)]
    device: Option<String>,
    #[arg(long)]
    package: Option<String>,
    #[arg(long = "type")]
    resource_type: Option<String>,
    #[arg(long)]
    watchface_id: Option<String>,
    #[arg(long)]
    wait: bool,
}

#[derive(Subcommand)]
enum QueueCommand {
    List,
    Status { id: String },
}

#[derive(Subcommand)]
enum ConfigCommand {
    Get { key: Option<String> },
    Set { key: String, value: String },
}

async fn call(client: &mut Client, method: &str, params: Value) -> Result<Value> {
    client.call(method, params).await
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn device_label(device: &Value) -> String {
    let name = device
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("device");
    let address = device.get("address").and_then(Value::as_str).unwrap_or("");
    format!("{name} ({address})")
}

fn read_authkey() -> Result<String> {
    let mut value = String::new();
    std::io::stdin().read_to_string(&mut value)?;
    let value = value.trim().to_string();
    if value.is_empty() {
        anyhow::bail!("authkey is empty");
    }
    Ok(value)
}

fn parse_channels(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for part in input.split(',') {
        let value = part.trim();
        if value.is_empty() {
            continue;
        }
        out.push(
            value
                .parse::<u8>()
                .with_context(|| format!("invalid channel: {value}"))?,
        );
    }
    if out.is_empty() {
        anyhow::bail!("at least one channel is required");
    }
    Ok(out)
}

fn print_install(job: &Value) {
    let status = job
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let progress = job.get("progress").and_then(Value::as_f64).unwrap_or(0.0);
    let message = job.get("message").and_then(Value::as_str);
    match message {
        Some(message) => println!(
            "{} {:.0}% {} ({})",
            job.get("id").and_then(Value::as_str).unwrap_or(""),
            progress * 100.0,
            status,
            message
        ),
        None => println!(
            "{} {:.0}% {}",
            job.get("id").and_then(Value::as_str).unwrap_or(""),
            progress * 100.0,
            status
        ),
    }
}

fn print_device_line(device: &Value) {
    let state = if device
        .get("connected")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "connected"
    } else if device
        .get("connecting")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "connecting"
    } else {
        "disconnected"
    };
    let auth = if device.get("auth").and_then(Value::as_bool).unwrap_or(false) {
        "auth stored"
    } else {
        "no auth"
    };
    let driver = device.get("driver").and_then(Value::as_str).unwrap_or("?");
    let transport = device
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let mut flags = Vec::new();
    if device
        .get("default")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        flags.push("default");
    }
    if device
        .get("autoConnect")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        flags.push("auto");
    }
    let suffix = if flags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", flags.join(" "))
    };
    println!(
        "{} [{}] [{}] [{}:{}]{}",
        device_label(device),
        state,
        auth,
        driver,
        transport,
        suffix
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let socket = match cli.socket {
        Some(value) => value,
        None => default_socket_path()?,
    };
    let mut client = Client::connect(&socket).await?;

    match cli.command {
        Command::Daemon {
            command: DaemonCommand::Info,
        } => {
            let value = call(&mut client, "daemon.info", json!({})).await?;
            if cli.json {
                print_json(&value)?;
            } else {
                println!(
                    "astroboxd {} on {}",
                    value.get("version").and_then(Value::as_str).unwrap_or("?"),
                    value.get("socket").and_then(Value::as_str).unwrap_or("?")
                );
                let sessions = value
                    .get("sessions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                println!("connected: {}", sessions.len());
                for session in sessions {
                    println!("  {}", device_label(&session));
                }
            }
        }
        Command::Device { command } => match command {
            DeviceCommand::Add(args) => {
                let authkey = if args.authkey_stdin {
                    Some(read_authkey()?)
                } else {
                    None
                };
                let value = call(
                    &mut client,
                    "device.add",
                    json!({
                        "id": args.id,
                        "name": args.name,
                        "address": args.address,
                        "authkey": authkey,
                        "driver": args.driver,
                        "transport": args.transport,
                        "model": args.model,
                        "autoConnect": args.auto_connect,
                        "sarVersion": args.sar_version,
                        "channels": args.channels.as_deref().map(parse_channels).transpose()?,
                        "forceAndroid": args.force_android,
                        "mtu": args.mtu,
                    }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    println!("saved {}", device_label(&value["device"]));
                }
            }
            DeviceCommand::Remove { device } | DeviceCommand::Forget { device } => {
                let value = call(&mut client, "device.remove", json!({ "device": device })).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    println!("removed");
                }
            }
            DeviceCommand::List => {
                let value = call(&mut client, "device.list", json!({})).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    let devices = value
                        .get("devices")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if devices.is_empty() {
                        println!("no devices configured");
                    }
                    for device in devices {
                        print_device_line(&device);
                    }
                }
            }
            DeviceCommand::Info { device } => {
                let value = call(&mut client, "device.info", json!({ "device": device })).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    let device = &value["device"];
                    println!("{}", device_label(device));
                    println!(
                        "driver: {}  transport: {}",
                        device.get("driver").and_then(Value::as_str).unwrap_or("?"),
                        device
                            .get("transport")
                            .and_then(Value::as_str)
                            .unwrap_or("?")
                    );
                    println!(
                        "connected: {}  auth: {}",
                        device
                            .get("connected")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        device.get("auth").and_then(Value::as_bool).unwrap_or(false)
                    );
                    println!(
                        "last seen: {}  last connected: {}",
                        device
                            .get("lastSeen")
                            .map(Value::to_string)
                            .unwrap_or_else(|| "never".to_string()),
                        device
                            .get("lastConnected")
                            .map(Value::to_string)
                            .unwrap_or_else(|| "never".to_string())
                    );
                }
            }
            DeviceCommand::Default { device } => {
                let value =
                    call(&mut client, "device.default", json!({ "device": device })).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    println!("default set");
                }
            }
            DeviceCommand::Scan { seconds, transport } => {
                let value = call(
                    &mut client,
                    "device.scan",
                    json!({ "seconds": seconds, "transport": transport }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    for device in value
                        .get("devices")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                    {
                        let transport = device
                            .get("transport")
                            .and_then(Value::as_str)
                            .unwrap_or("?");
                        let saved = if device
                            .get("saved")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            " saved"
                        } else {
                            ""
                        };
                        println!("{} [{}]{}", device_label(&device), transport, saved);
                    }
                }
            }
            DeviceCommand::Connect {
                device,
                last,
                saved,
                retry,
            } => {
                let value = call(
                    &mut client,
                    "device.connect",
                    json!({
                        "device": device,
                        "last": last,
                        "saved": saved,
                        "retrySeconds": retry,
                    }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    println!("connected {}", device_label(&value["device"]));
                }
            }
            DeviceCommand::Disconnect { device, all } => {
                let value = call(
                    &mut client,
                    "device.disconnect",
                    json!({ "device": device, "all": all }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    println!("disconnected");
                }
            }
            DeviceCommand::Apps { device } => {
                let value =
                    call(&mut client, "device.apps.list", json!({ "device": device })).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    for app in value
                        .get("apps")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                    {
                        println!(
                            "{} {} v{}",
                            app.get("package").and_then(Value::as_str).unwrap_or("?"),
                            app.get("name").and_then(Value::as_str).unwrap_or("?"),
                            app.get("versionCode").and_then(Value::as_u64).unwrap_or(0)
                        );
                    }
                }
            }
            DeviceCommand::App { command } => match command {
                AppCommand::Open {
                    package,
                    device,
                    page,
                } => {
                    let value = call(
                        &mut client,
                        "device.app.open",
                        json!({ "device": device, "package": package, "page": page }),
                    )
                    .await?;
                    if cli.json {
                        print_json(&value)?;
                    } else {
                        println!("opened");
                    }
                }
                AppCommand::Remove { package, device } => {
                    let value = call(
                        &mut client,
                        "device.app.remove",
                        json!({ "device": device, "package": package }),
                    )
                    .await?;
                    if cli.json {
                        print_json(&value)?;
                    } else {
                        println!("removed");
                    }
                }
            },
        },
        Command::Install(args) => {
            let value = call(
                &mut client,
                "install.start",
                json!({
                    "path": args.path,
                    "device": args.device,
                    "packageName": args.package,
                    "resourceType": args.resource_type,
                    "watchfaceId": args.watchface_id,
                }),
            )
            .await?;
            if cli.json {
                print_json(&value)?;
            } else if let Some(job) = value.get("job") {
                print_install(job);
            }
            if !args.wait {
                return Ok(());
            }
            let id = value
                .get("job")
                .and_then(|job| job.get("id"))
                .and_then(Value::as_str)
                .context("install did not return a job id")?
                .to_string();
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let value = call(&mut client, "install.status", json!({ "id": id })).await?;
                let job = value.get("job").cloned().unwrap_or(Value::Null);
                if cli.json {
                    print_json(&job)?;
                } else {
                    print_install(&job);
                }
                match job.get("status").and_then(Value::as_str) {
                    Some("succeeded") => break,
                    Some("failed") => anyhow::bail!(
                        "{}",
                        job.get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("install failed")
                    ),
                    _ => {}
                }
            }
        }
        Command::Queue { command } => match command {
            QueueCommand::List => {
                let value = call(&mut client, "queue.list", json!({})).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    for job in value
                        .get("jobs")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                    {
                        print_install(&job);
                    }
                }
            }
            QueueCommand::Status { id } => {
                let value = call(&mut client, "install.status", json!({ "id": id })).await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    print_install(&value["job"]);
                }
            }
        },
        Command::Config { command } => match command {
            ConfigCommand::Get { key } => {
                let value = call(
                    &mut client,
                    "config.get",
                    json!({ "key": key.unwrap_or_default() }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    for (key, value) in value.as_object().into_iter().flatten() {
                        println!("{} = {}", key, value.as_str().unwrap_or(&value.to_string()));
                    }
                }
            }
            ConfigCommand::Set { key, value } => {
                let value = call(
                    &mut client,
                    "config.set",
                    json!({ "key": key, "value": value }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    println!("updated");
                }
            }
        },
        Command::Events { follow, after } => {
            let mut cursor = after;
            loop {
                let value = call(
                    &mut client,
                    "events.poll",
                    json!({ "after": cursor, "limit": 100 }),
                )
                .await?;
                if cli.json {
                    print_json(&value)?;
                } else {
                    for event in value
                        .get("events")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                    {
                        cursor = event.get("id").and_then(Value::as_i64).unwrap_or(cursor);
                        println!(
                            "{} {} {}",
                            cursor,
                            event.get("kind").and_then(Value::as_str).unwrap_or("?"),
                            event.get("payload").cloned().unwrap_or(Value::Null)
                        );
                    }
                }
                if !follow {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
    Ok(())
}
