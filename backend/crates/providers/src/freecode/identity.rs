use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Machine fingerprint (`x-freecode-machine-identity`), byte-identical to the
/// freecode desktop client's `calculateMachineIdentity`.
const IDENTITY_VERSION: u32 = 1;
const MAX_MAC_ADDRESSES: usize = 8;
const DEFAULT_NODE_VERSION: &str = "v22.20.0";

const GENERIC_HARDWARE_UUIDS: &[&str] = &[
    "03000200040005000006000700080009",
    "00020003000400050006000700080009",
    "123456781234567890abcddeefaabbcc",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotCpu {
    pub brand: String,
    pub cores: i64,
    pub manufacturer: String,
    #[serde(rename = "physicalCores")]
    pub physical_cores: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotNetwork {
    #[serde(rename = "interfaceCount")]
    pub interface_count: i64,
    #[serde(rename = "macAddresses")]
    pub mac_addresses: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotOs {
    pub arch: String,
    pub distro: String,
    pub hostname: String,
    pub platform: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotRuntime {
    pub arch: String,
    #[serde(rename = "cpuCount")]
    pub cpu_count: i64,
    #[serde(rename = "memoryBucketGiB")]
    pub memory_bucket_gib: i64,
    #[serde(rename = "nodeVersion")]
    pub node_version: String,
    pub platform: String,
    pub shell: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotSystem {
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub uuid: String,
}

/// Field order is the desktop's `stableJson` key order (alphabetical at every
/// level) so the fingerprint is byte-identical.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineSnapshot {
    pub cpu: SnapshotCpu,
    #[serde(rename = "machineId")]
    pub machine_id: String,
    pub network: SnapshotNetwork,
    pub os: SnapshotOs,
    pub runtime: SnapshotRuntime,
    pub system: SnapshotSystem,
}

#[derive(Debug, Clone, Serialize)]
struct SystemShape<'a> {
    arch: &'a str,
    cpu: &'a SnapshotCpu,
    distro: &'a str,
    manufacturer: &'a str,
    #[serde(rename = "memoryBucketGiB")]
    memory_bucket_gib: i64,
    model: &'a str,
    platform: &'a str,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineIdentity {
    pub version: u32,
    pub fingerprint: String,
    pub quality: String,
    pub components: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
struct EncodedIdentity<'a> {
    v: u32,
    f: &'a str,
    q: &'a str,
    c: &'a BTreeMap<String, Value>,
}

impl MachineIdentity {
    /// base64url(JSON) header value for `x-freecode-machine-identity`.
    pub fn encoded(&self) -> String {
        let payload = EncodedIdentity {
            v: self.version,
            f: &self.fingerprint,
            q: &self.quality,
            c: &self.components,
        };
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        URL_SAFE_NO_PAD.encode(bytes)
    }
}

fn sha256_b64url(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

pub fn clean_signal(value: &str) -> String {
    let r = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if r.is_empty() {
        return String::new();
    }
    match r.to_ascii_lowercase().as_str() {
        "unknown" | "none" | "null" | "default string" | "to be filled by o.e.m."
        | "to be filled by o.e.m" | "not specified" | "not applicable" | "n/a"
        | "system serial number" | "system product name" => return String::new(),
        _ => {}
    }
    if r.trim_matches('0').is_empty() {
        return String::new();
    }
    r
}

pub fn hardware_uuid(value: &str) -> String {
    let hexed = value.replace('-', "").to_ascii_lowercase();
    if hexed.len() == 32 {
        let first = &hexed[0..2];
        let mut same = true;
        let mut i = 2;
        while i < 32 {
            if &hexed[i..i + 2] != first {
                same = false;
                break;
            }
            i += 2;
        }
        if same {
            return String::new();
        }
    }
    if GENERIC_HARDWARE_UUIDS.contains(&hexed.as_str()) {
        return String::new();
    }
    value.to_string()
}

pub fn valid_mac(value: &str) -> bool {
    if value.len() != 17 || value == "00:00:00:00:00:00" {
        return false;
    }
    value.bytes().enumerate().all(|(i, c)| {
        if i % 3 == 2 {
            c == b':'
        } else {
            c.is_ascii_hexdigit()
        }
    })
}

pub fn memory_bucket_gib(total_bytes: u64) -> i64 {
    let mut gib = total_bytes as f64 / (1u64 << 30) as f64;
    if gib < 1.0 {
        gib = 1.0;
    }
    let mut exp = gib.log2().round() as i32;
    if exp < 0 {
        exp = 0;
    }
    1i64 << (exp as u32)
}

fn cpu_manufacturer(model: &str) -> String {
    let low = model.to_ascii_lowercase();
    if low.contains("apple") {
        "Apple Inc.".to_string()
    } else if low.contains("intel") {
        "Intel".to_string()
    } else if low.contains("amd") {
        "AMD".to_string()
    } else {
        String::new()
    }
}

pub fn node_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x64".to_string(),
        "x86" => "ia32".to_string(),
        "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    }
}

pub fn node_platform() -> String {
    if cfg!(target_os = "windows") {
        "win32".to_string()
    } else {
        std::env::consts::OS.to_string()
    }
}

pub fn device_label() -> String {
    if cfg!(target_os = "windows") {
        "Free Code on Windows".to_string()
    } else if cfg!(target_os = "macos") {
        "Free Code on macOS".to_string()
    } else if cfg!(target_os = "linux") {
        "Free Code on Linux".to_string()
    } else {
        "Free Code".to_string()
    }
}

fn shell_name() -> String {
    if !cfg!(target_os = "windows") {
        return "bash".to_string();
    }
    let sh = std::env::var("ComSpec")
        .or_else(|_| std::env::var("COMSPEC"))
        .or_else(|_| std::env::var("SHELL"))
        .unwrap_or_default();
    if sh.is_empty() {
        return String::new();
    }
    Path::new(&sh)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn run_cmd(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn read_first(paths: &[&str]) -> String {
    for path in paths {
        if let Ok(content) = fs::read_to_string(path) {
            let trimmed = content.trim().to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    String::new()
}

fn hostname() -> String {
    let out = run_cmd("hostname", &[]);
    let trimmed = out.trim().to_string();
    if !trimmed.is_empty() {
        return trimmed;
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_default()
}

fn kernel_release() -> String {
    if cfg!(target_os = "windows") {
        return String::new();
    }
    run_cmd("uname", &["-r"]).trim().to_string()
}

fn os_type_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows_NT"
    } else if cfg!(target_os = "macos") {
        "Darwin"
    } else {
        "Linux"
    }
}

#[derive(Debug, Default)]
struct RawHardware {
    machine_id: String,
    manufacturer: String,
    model: String,
    serial: String,
    uuid: String,
    cpu_brand: String,
    cpu_vendor: String,
    cores: i64,
    physical: i64,
    distro: String,
}

fn parse_machine_guid(output: &str) -> String {
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 || !fields[0].eq_ignore_ascii_case("MachineGuid") {
            continue;
        }
        let guid = fields[fields.len() - 1].trim();
        let trimmed = guid.trim_matches(|c| c == '{' || c == '}');
        if trimmed.len() != 36 || trimmed.matches('-').count() != 4 {
            continue;
        }
        if hardware_uuid(trimmed).is_empty() {
            continue;
        }
        return guid.to_string();
    }
    String::new()
}

fn any_int(value: &Value) -> i64 {
    match value {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn windows_hardware() -> RawHardware {
    let mut raw = RawHardware::default();
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let reg = format!("{root}\\System32\\reg.exe");
    let ps = format!("{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");

    let reg_out = run_cmd(
        &reg,
        &["query", "HKLM\\SOFTWARE\\Microsoft\\Cryptography", "/v", "MachineGuid"],
    );
    let guid = parse_machine_guid(&reg_out);
    if !guid.is_empty() {
        raw.machine_id = guid;
    }
    const CIM: &str = "$p=Get-CimInstance Win32_ComputerSystemProduct -ErrorAction SilentlyContinue;$c=Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue;$b=Get-CimInstance Win32_BIOS -ErrorAction SilentlyContinue;$x=Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue|Select-Object -First 1;[pscustomobject]@{Manufacturer=$c.Manufacturer;Model=$c.Model;Serial=$b.SerialNumber;Uuid=$p.UUID;CpuManufacturer=$x.Manufacturer;CpuBrand=$x.Name;Cores=$x.NumberOfLogicalProcessors;PhysicalCores=$x.NumberOfCores}|ConvertTo-Json -Compress";
    let out = run_cmd(
        &ps,
        &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", CIM],
    );
    if let Ok(v) = serde_json::from_str::<Value>(out.trim()) {
        raw.manufacturer = v["Manufacturer"].as_str().unwrap_or("").to_string();
        raw.model = v["Model"].as_str().unwrap_or("").to_string();
        raw.serial = v["Serial"].as_str().unwrap_or("").to_string();
        raw.uuid = v["Uuid"].as_str().unwrap_or("").to_string();
        raw.cpu_vendor = v["CpuManufacturer"].as_str().unwrap_or("").to_string();
        raw.cpu_brand = v["CpuBrand"].as_str().unwrap_or("").to_string();
        raw.cores = any_int(&v["Cores"]);
        raw.physical = any_int(&v["PhysicalCores"]);
    }
    let release = windows_release(&reg);
    raw.distro = format!("Windows {release}");
    raw
}

fn windows_release(reg: &str) -> String {
    let out = run_cmd(
        reg,
        &["query", "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"],
    );
    let mut vals = std::collections::HashMap::new();
    for line in out.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 3 && fields[1].starts_with("REG_") {
            vals.insert(fields[0].to_string(), fields[2..].join(" "));
        }
    }
    let major = vals.get("CurrentMajorVersionNumber").cloned().unwrap_or_default();
    let minor = vals.get("CurrentMinorVersionNumber").cloned().unwrap_or_default();
    let build = vals.get("CurrentBuildNumber").cloned().unwrap_or_default();
    if major.is_empty() || minor.is_empty() || build.is_empty() {
        return kernel_release();
    }
    format!("{major}.{minor}.{build}")
}

fn linux_hardware() -> RawHardware {
    let mut raw = RawHardware {
        machine_id: read_first(&["/etc/machine-id", "/var/lib/dbus/machine-id"]),
        manufacturer: read_first(&["/sys/class/dmi/id/sys_vendor"]),
        model: read_first(&["/sys/class/dmi/id/product_name"]),
        serial: read_first(&["/sys/class/dmi/id/product_serial"]),
        uuid: read_first(&["/sys/class/dmi/id/product_uuid"]),
        ..Default::default()
    };
    let rel = read_first(&["/etc/os-release"]);
    if !rel.is_empty() {
        for line in rel.lines() {
            if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
                raw.distro = rest.trim_matches(|c| c == '"' || c == '\'').to_string();
            }
        }
    }
    raw
}

fn darwin_hardware() -> RawHardware {
    let mut raw = RawHardware::default();
    let out = run_cmd(
        "/usr/sbin/ioreg",
        &["-rd1", "-c", "IOPlatformExpertDevice"],
    );
    let pick = |key: &str| -> String {
        let needle = format!("\"{key}\"");
        let Some(idx) = out.find(&needle) else {
            return String::new();
        };
        let rest = &out[idx + needle.len()..];
        let Some(eq) = rest.find('=') else {
            return String::new();
        };
        let val = rest[eq + 1..].trim_start();
        let val = val.trim_start_matches('<');
        let val = val.strip_prefix('"').unwrap_or(val);
        match val.find(|c| c == '"' || c == '>') {
            Some(end) => val[..end].to_string(),
            None => String::new(),
        }
    };
    raw.uuid = pick("IOPlatformUUID");
    raw.machine_id = raw.uuid.clone();
    raw.serial = pick("IOPlatformSerialNumber");
    raw.model = pick("model");
    raw.manufacturer = pick("manufacturer");
    if raw.manufacturer.is_empty() {
        raw.manufacturer = "Apple Inc.".to_string();
    }
    let sys = run_cmd(
        "/usr/sbin/sysctl",
        &["-n", "machdep.cpu.brand_string", "hw.physicalcpu", "hw.logicalcpu"],
    );
    let lines: Vec<&str> = sys.trim().lines().collect();
    if !lines.is_empty() {
        raw.cpu_brand = lines[0].trim().to_string();
    }
    if lines.len() > 1 {
        raw.physical = lines[1].trim().parse().unwrap_or(0);
    }
    if lines.len() > 2 {
        raw.cores = lines[2].trim().parse().unwrap_or(0);
    }
    raw.distro = format!("macOS {}", kernel_release());
    raw
}

fn platform_hardware() -> RawHardware {
    if cfg!(target_os = "windows") {
        windows_hardware()
    } else if cfg!(target_os = "macos") {
        darwin_hardware()
    } else {
        linux_hardware()
    }
}

#[derive(Debug, Clone, Default)]
struct IfaceInfo {
    name: String,
    internal: bool,
    macs: Vec<String>,
}

pub fn is_virtual_interface(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "veth", "docker", "br-", "virbr", "lxcbr", "lxdbr", "podman", "cni", "flannel", "vxlan",
        "kube-", "tun", "tap", "tailscale", "wg", "dummy", "zt",
    ]
    .iter()
    .any(|prefix| n.starts_with(prefix))
}

fn net_interfaces() -> Vec<IfaceInfo> {
    if cfg!(target_os = "linux") {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir("/sys/class/net") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let mac = fs::read_to_string(entry.path().join("address"))
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let mut info = IfaceInfo {
                    internal: name == "lo",
                    name,
                    macs: Vec::new(),
                };
                if valid_mac(&mac) {
                    info.macs.push(mac);
                }
                out.push(info);
            }
        }
        return out;
    }
    if cfg!(target_os = "macos") {
        let text = run_cmd("/sbin/ifconfig", &["-a"]);
        let mut out: Vec<IfaceInfo> = Vec::new();
        for line in text.lines() {
            if !line.starts_with(char::is_whitespace) {
                let name = line
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !name.is_empty() {
                    out.push(IfaceInfo {
                        internal: name == "lo0",
                        name,
                        macs: Vec::new(),
                    });
                }
            } else if let Some(pos) = line.find("ether ")
                && let Some(current) = out.last_mut()
            {
                let mac = line[pos + "ether ".len()..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if valid_mac(&mac) {
                    current.macs.push(mac);
                }
            }
        }
        return out;
    }
    let text = run_cmd(
        "powershell",
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-NetAdapter | ForEach-Object { $_.Name + '|' + $_.MacAddress }",
        ],
    );
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('|');
        let name = parts.next().unwrap_or("").trim().to_string();
        let mac = parts.next().unwrap_or("").trim().replace('-', ":").to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let mut info = IfaceInfo {
            internal: name.to_ascii_lowercase().contains("loopback"),
            name,
            macs: Vec::new(),
        };
        if valid_mac(&mac) {
            info.macs.push(mac);
        }
        out.push(info);
    }
    out
}

pub fn total_memory() -> u64 {
    if cfg!(target_os = "linux") {
        if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:")
                    && let Some(num) = rest.split_whitespace().next()
                    && let Ok(kb) = num.parse::<u64>()
                {
                    return kb * 1024;
                }
            }
        }
        return 0;
    }
    if cfg!(target_os = "macos") {
        let out = run_cmd("/usr/sbin/sysctl", &["-n", "hw.memsize"]);
        return out.trim().parse::<u64>().unwrap_or(0);
    }
    let out = run_cmd(
        "powershell",
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
        ],
    );
    out.trim().parse::<u64>().unwrap_or(0)
}

pub fn normalize_snapshot(input: MachineSnapshot) -> MachineSnapshot {
    let t = |v: &str| clean_signal(v);
    let mut macs: Vec<String> = Vec::new();
    for mac in &input.network.mac_addresses {
        let cleaned = t(mac);
        if !cleaned.is_empty() && !macs.contains(&cleaned) {
            macs.push(cleaned);
        }
    }
    macs.sort();
    MachineSnapshot {
        cpu: SnapshotCpu {
            brand: t(&input.cpu.brand),
            cores: input.cpu.cores.max(0),
            manufacturer: t(&input.cpu.manufacturer),
            physical_cores: input.cpu.physical_cores.max(0),
        },
        machine_id: t(&input.machine_id),
        network: SnapshotNetwork {
            interface_count: input.network.interface_count.max(0),
            mac_addresses: macs,
        },
        os: SnapshotOs {
            arch: t(&input.os.arch),
            distro: t(&input.os.distro),
            hostname: t(&input.os.hostname),
            platform: t(&input.os.platform),
        },
        runtime: SnapshotRuntime {
            arch: t(&input.runtime.arch),
            cpu_count: input.runtime.cpu_count.max(0),
            memory_bucket_gib: input.runtime.memory_bucket_gib.max(0),
            node_version: t(&input.runtime.node_version),
            platform: t(&input.runtime.platform),
            shell: t(&input.runtime.shell),
        },
        system: SnapshotSystem {
            manufacturer: t(&input.system.manufacturer),
            model: t(&input.system.model),
            serial: t(&input.system.serial),
            uuid: hardware_uuid(&t(&input.system.uuid)),
        },
    }
}

fn component_hash(kind: &str, value: &str) -> Option<String> {
    if value.is_empty() || value == "{}" {
        return None;
    }
    Some(sha256_b64url(&format!(
        "freecode:machine-component:v{IDENTITY_VERSION}:{kind}\u{0}{value}"
    )))
}

pub fn compute_identity(snapshot: &MachineSnapshot) -> MachineIdentity {
    let strong = usize::from(!snapshot.machine_id.is_empty())
        + usize::from(!snapshot.system.uuid.is_empty());
    let quality = if strong > 0 {
        "strong"
    } else if !snapshot.network.mac_addresses.is_empty() {
        "medium"
    } else {
        "weak"
    };

    let mut components: BTreeMap<String, Value> = BTreeMap::new();
    let mut add = |kind: &str, value: &str| {
        if let Some(hash) = component_hash(kind, value) {
            components.insert(kind.to_string(), Value::String(hash));
        }
    };
    add("os_machine", &snapshot.machine_id);
    add("hardware_uuid", &snapshot.system.uuid);
    add("hardware_serial", &snapshot.system.serial);
    add("hostname", &snapshot.os.hostname);
    let shape = SystemShape {
        arch: &snapshot.os.arch,
        cpu: &snapshot.cpu,
        distro: &snapshot.os.distro,
        manufacturer: &snapshot.system.manufacturer,
        memory_bucket_gib: snapshot.runtime.memory_bucket_gib,
        model: &snapshot.system.model,
        platform: &snapshot.os.platform,
    };
    if let Some(hash) = component_hash(
        "system_shape",
        &serde_json::to_string(&shape).unwrap_or_default(),
    ) {
        components.insert("system_shape".to_string(), Value::String(hash));
    }
    let macs: Vec<Value> = snapshot
        .network
        .mac_addresses
        .iter()
        .take(MAX_MAC_ADDRESSES)
        .filter_map(|mac| component_hash("mac", mac).map(Value::String))
        .collect();
    if !macs.is_empty() {
        components.insert("mac".to_string(), Value::Array(macs));
    }

    let snapshot_json = serde_json::to_string(snapshot).unwrap_or_default();
    let fingerprint = sha256_b64url(&format!(
        "freecode:machine-fingerprint:v{IDENTITY_VERSION}\u{0}{snapshot_json}"
    ));
    MachineIdentity {
        version: IDENTITY_VERSION,
        fingerprint,
        quality: quality.to_string(),
        components,
    }
}

fn host_snapshot() -> &'static MachineSnapshot {
    static SNAPSHOT: OnceLock<MachineSnapshot> = OnceLock::new();
    SNAPSHOT.get_or_init(hardware_snapshot)
}

fn hardware_snapshot() -> MachineSnapshot {
    let raw = platform_hardware();
    let ifaces = net_interfaces();
    let mut macs: Vec<String> = Vec::new();
    let mut count = 0i64;
    for iface in &ifaces {
        if iface.internal || is_virtual_interface(&iface.name) {
            continue;
        }
        count += 1;
        for mac in &iface.macs {
            let lower = mac.to_ascii_lowercase();
            if valid_mac(&lower)
                && !lower.starts_with("ff:")
                && !lower.starts_with("02:")
                && !macs.contains(&lower)
            {
                macs.push(lower);
            }
        }
    }
    macs.sort();

    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as i64)
        .unwrap_or(1);
    let cores = if raw.cores == 0 { cpus } else { raw.cores };
    let physical = if raw.physical == 0 { cpus } else { raw.physical };
    let maker = if raw.cpu_vendor.is_empty() {
        cpu_manufacturer(&raw.cpu_brand)
    } else {
        raw.cpu_vendor.clone()
    };
    let distro = if raw.distro.is_empty() {
        format!("{} {}", os_type_name(), kernel_release())
    } else {
        raw.distro
    };
    normalize_snapshot(MachineSnapshot {
        cpu: SnapshotCpu {
            brand: raw.cpu_brand,
            cores,
            manufacturer: maker,
            physical_cores: physical,
        },
        machine_id: raw.machine_id,
        network: SnapshotNetwork {
            interface_count: count,
            mac_addresses: macs,
        },
        os: SnapshotOs {
            arch: node_arch(),
            distro,
            hostname: hostname(),
            platform: node_platform(),
        },
        runtime: SnapshotRuntime {
            arch: node_arch(),
            cpu_count: cpus,
            memory_bucket_gib: memory_bucket_gib(total_memory()),
            node_version: DEFAULT_NODE_VERSION.to_string(),
            platform: node_platform(),
            shell: shell_name(),
        },
        system: SnapshotSystem {
            manufacturer: raw.manufacturer,
            model: raw.model,
            serial: raw.serial,
            uuid: raw.uuid,
        },
    })
}

/// Host identity (no per-account salt).
pub fn detect_identity() -> MachineIdentity {
    compute_identity(host_snapshot())
}

pub fn derive_uuid(salt: &str, kind: &str, base: &str) -> String {
    let digest = Sha256::digest(
        format!("freecode:device-salt:v1\u{0}{kind}\u{0}{salt}\u{0}{base}").as_bytes(),
    );
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&b[0..4]),
        hex::encode(&b[4..6]),
        hex::encode(&b[6..8]),
        hex::encode(&b[8..10]),
        hex::encode(&b[10..16])
    )
}

pub fn salt_suffix(salt: &str) -> String {
    let digest = Sha256::digest(format!("freecode:device-salt-host:v1\u{0}{salt}").as_bytes());
    hex::encode(&digest[..3])
}

pub fn derive_snapshot(base: &MachineSnapshot, salt: &str) -> MachineSnapshot {
    let mut out = base.clone();
    // Containers frequently lack a readable machineId / product_uuid (non-root
    // cannot read root-only /sys DMI ids, and /etc/machine-id is often empty).
    // Upstream requires quality=strong, so fall back to a salt-derived seed so
    // every account still presents a strong device identity.
    let machine_base = if !out.machine_id.is_empty() {
        out.machine_id.clone()
    } else {
        format!("container-seed:{}", out.os.hostname)
    };
    let uuid_base = if !out.system.uuid.is_empty() {
        out.system.uuid.clone()
    } else {
        machine_base.clone()
    };
    out.machine_id = derive_uuid(salt, "machine", &machine_base);
    out.system.uuid = derive_uuid(salt, "uuid", &uuid_base);
    if !out.os.hostname.is_empty() {
        out.os.hostname = format!("{}-{}", out.os.hostname, salt_suffix(salt));
    }
    out
}

/// Per-account identity derived from the host snapshot + a persisted salt.
pub fn detect_identity_for_salt(salt: &str) -> MachineIdentity {
    if salt.trim().is_empty() {
        return detect_identity();
    }
    compute_identity(&derive_snapshot(host_snapshot(), salt.trim()))
}

/// Derives the installation id (`h1_<64 hex>`) from a device salt.
pub fn install_id_for_salt(salt: &str) -> String {
    let digest = Sha256::digest(format!("freecode:install-id:v1\u{0}{salt}").as_bytes());
    format!("h1_{}", hex::encode(digest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> MachineSnapshot {
        normalize_snapshot(MachineSnapshot {
            cpu: SnapshotCpu {
                brand: "11th Gen Intel(R) Core(TM) i5-11400H @ 2.70GHz".into(),
                cores: 12,
                manufacturer: "GenuineIntel".into(),
                physical_cores: 6,
            },
            machine_id: "f5d69801-81a8-42f3-86f6-f0a8b9d67239".into(),
            network: SnapshotNetwork {
                interface_count: 4,
                mac_addresses: vec![
                    "54:6c:eb:1a:7a:c5".into(),
                    "54:6c:eb:1a:7a:c5".into(),
                ],
            },
            os: SnapshotOs {
                arch: "x64".into(),
                distro: "Windows 10.0.26300".into(),
                hostname: "Lizi".into(),
                platform: "win32".into(),
            },
            runtime: SnapshotRuntime {
                arch: "x64".into(),
                cpu_count: 12,
                memory_bucket_gib: 16,
                node_version: "v22.20.0".into(),
                platform: "win32".into(),
                shell: "cmd.exe".into(),
            },
            system: SnapshotSystem {
                manufacturer: "LENOVO".into(),
                model: "82JK".into(),
                serial: "PF3W2FJF".into(),
                uuid: "F28DBB7C-E3A9-11EC-80F2-6C24089F4971".into(),
            },
        })
    }

    #[test]
    fn snapshot_shape_matches_desktop() {
        let s = sample_snapshot();
        let want = r#"{"cpu":{"brand":"11th Gen Intel(R) Core(TM) i5-11400H @ 2.70GHz","cores":12,"manufacturer":"GenuineIntel","physicalCores":6},"machineId":"f5d69801-81a8-42f3-86f6-f0a8b9d67239","network":{"interfaceCount":4,"macAddresses":["54:6c:eb:1a:7a:c5"]},"os":{"arch":"x64","distro":"Windows 10.0.26300","hostname":"Lizi","platform":"win32"},"runtime":{"arch":"x64","cpuCount":12,"memoryBucketGiB":16,"nodeVersion":"v22.20.0","platform":"win32","shell":"cmd.exe"},"system":{"manufacturer":"LENOVO","model":"82JK","serial":"PF3W2FJF","uuid":"F28DBB7C-E3A9-11EC-80F2-6C24089F4971"}}"#;
        assert_eq!(serde_json::to_string(&s).unwrap(), want);
    }

    #[test]
    fn identity_matches_desktop_prototype() {
        let id = compute_identity(&sample_snapshot());
        assert_eq!(id.quality, "strong");
        assert_eq!(id.fingerprint, "s8YmnQWmcjQUYaBJFI2mPHtghOdc9ZF2w3WR_YQJNLs");
        assert_eq!(
            id.encoded(),
            "eyJ2IjoxLCJmIjoiczhZbW5RV21jalFVWWFCSkZJMm1QSHRnaE9kYzlaRjJ3M1dSX1lRSk5McyIsInEiOiJzdHJvbmciLCJjIjp7ImhhcmR3YXJlX3NlcmlhbCI6IklxbXNVRWRscENUalVJV2VoQkJsYmFPeW9qa0thOEU4MV9aWC11ZDcwdlUiLCJoYXJkd2FyZV91dWlkIjoiRmVHbnR1YUItcWgyT2pSelh3ODI3azFPRUNaQVVRamtrbV9jTFk2YTZ3USIsImhvc3RuYW1lIjoiSmU1QlVxSUhHczdHbmd2WjB6V2ktMTBpSC1LMTFEV3NZb1lNUW4tZ3JtMCIsIm1hYyI6WyJhYVJSc1E2NkYyWUMxd0Z3bzc5OTVscVNEQjY4ZDZEOVZEVkY0Rlhqd2VnIl0sIm9zX21hY2hpbmUiOiItc0RzV0pyLThQdDJCMzh1QW5uX3pQODRTTUsyY09fd1lmLW5XSTBkdHk0Iiwic3lzdGVtX3NoYXBlIjoiUk5TUHZEMGxpVnIwZkRIVVBIZFU3ZXVBRkhtcWZ0aUpESm5QRnlyV3A4cyJ9fQ"
        );
        let encoded = id.encoded();
        let raw = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        let payload: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(payload["v"], 1);
        assert_eq!(payload["f"], "s8YmnQWmcjQUYaBJFI2mPHtghOdc9ZF2w3WR_YQJNLs");
        assert_eq!(payload["q"], "strong");
        for key in [
            "os_machine",
            "hardware_uuid",
            "hardware_serial",
            "hostname",
            "system_shape",
            "mac",
        ] {
            assert!(payload["c"].get(key).is_some(), "missing component {key}");
        }
    }

    #[test]
    fn weak_and_medium_quality() {
        let medium = normalize_snapshot(MachineSnapshot {
            network: SnapshotNetwork {
                interface_count: 1,
                mac_addresses: vec!["54:6c:eb:1a:7a:c5".into()],
            },
            ..Default::default()
        });
        assert_eq!(compute_identity(&medium).quality, "medium");
        let empty = compute_identity(&normalize_snapshot(MachineSnapshot::default()));
        assert_eq!(empty.quality, "weak");
        assert!(!empty.components.contains_key("mac"));
    }

    #[test]
    fn clean_signal_and_hardware_uuid() {
        for (input, want) in [
            ("  Unknown ", ""),
            ("To Be Filled By O.E.M.", ""),
            ("00000000", ""),
            ("  LENOVO   IdeaPad ", "LENOVO IdeaPad"),
            ("Default string", ""),
            ("System Serial Number", ""),
            ("N/A", ""),
            ("PF3W2FJF", "PF3W2FJF"),
        ] {
            assert_eq!(clean_signal(input), want, "clean_signal({input:?})");
        }
        assert!(hardware_uuid("ffffffff-ffff-ffff-ffff-ffffffffffff").is_empty());
        assert!(hardware_uuid("03000200040005000006000700080009").is_empty());
        assert!(!hardware_uuid("F28DBB7C-E3A9-11EC-80F2-6C24089F4971").is_empty());
    }

    #[test]
    fn memory_bucket_rounds_to_power_of_two() {
        assert_eq!(memory_bucket_gib(16 << 30), 16);
        assert_eq!(memory_bucket_gib(15 << 30), 16);
        assert_eq!(memory_bucket_gib(2 << 30), 2);
        assert_eq!(memory_bucket_gib(0), 1);
    }

    #[test]
    fn derive_snapshot_per_account_salt() {
        let base = sample_snapshot();
        let host = compute_identity(&base);
        let a = compute_identity(&derive_snapshot(&base, "aaaa1111111111111111111111111111"));
        let b = compute_identity(&derive_snapshot(&base, "bbbb2222222222222222222222222222"));
        let a2 = compute_identity(&derive_snapshot(&base, "aaaa1111111111111111111111111111"));
        assert_eq!(a.fingerprint.len(), 43);
        assert_eq!(a.quality, "strong");
        assert_eq!(a.fingerprint, a2.fingerprint);
        assert_ne!(a.fingerprint, b.fingerprint);
        assert_ne!(a.fingerprint, host.fingerprint);
        assert!(a.components.contains_key("os_machine"));
        assert_eq!(
            derive_uuid("aaaa1111111111111111111111111111", "machine", &base.machine_id).len(),
            36
        );
    }

    #[test]
    fn derived_identity_is_strong_even_without_host_machine_ids() {
        // Simulates debian:bookworm-slim container: empty /etc/machine-id and
        // unreadable root-only product_uuid.
        let bare = normalize_snapshot(MachineSnapshot {
            network: SnapshotNetwork {
                interface_count: 1,
                mac_addresses: vec!["54:6c:eb:1a:7a:c5".into()],
            },
            os: SnapshotOs {
                hostname: "a1b2c3d4".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_ne!(compute_identity(&bare).quality, "strong");
        let derived = compute_identity(&derive_snapshot(&bare, "salt-1234567890abcdef"));
        assert_eq!(derived.quality, "strong");
        assert!(derived.components.contains_key("os_machine"));
        assert!(derived.components.contains_key("hardware_uuid"));
        let again = compute_identity(&derive_snapshot(&bare, "salt-1234567890abcdef"));
        assert_eq!(derived.fingerprint, again.fingerprint);
    }

    #[test]
    fn virtual_interfaces_excluded() {
        for name in [
            "veth1a2b3c", "docker0", "br-76765448bd6b", "virbr0", "tailscale0", "tun0", "wg0",
            "cni0",
        ] {
            assert!(is_virtual_interface(name), "{name} should be virtual");
        }
        for name in ["eth0", "enp3s0", "wlan0", "eno1", "en0"] {
            assert!(!is_virtual_interface(name), "{name} should not be virtual");
        }
    }
}
