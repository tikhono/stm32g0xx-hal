//! Generates `src/gpio_docs/<feature>.rs`: the `gpio!` invocations for one chip feature,
//! with a `#[doc = "..."]` on every pin listing its alternate functions, other signals
//! and package pin numbers. `gpio!` puts it on the `Parts` field and the pin type, so
//! rustdoc and editor hover on `gpioa.pa9` show what the pin can do.
//!
//! The docs are plain string literals on purpose: rust-analyzer doesn't expand
//! user-defined macros inside `#[doc = ...]`, so a lookup macro would be invisible on
//! hover.
//!
//! Input is the chip JSON from stm32-data (https://github.com/embassy-rs/stm32-data-generated),
//! which is extracted from ST's STM32CubeMX database:
//!
//! ```text
//! git clone --depth 1 https://github.com/embassy-rs/stm32-data-generated
//! cargo run --manifest-path tools/pin-docs/Cargo.toml --target host-tuple -- \
//!     stm32-data-generated/data/chips
//! ```
//!
//! (`--target host-tuple` overrides the HAL's thumbv6m default from .cargo/config.toml.)
//! Run from the repository root; it overwrites `src/gpio_docs/`.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs, process};

/// HAL feature → chip-name prefix in stm32-data, and whether the HAL enables GPIOE.
/// Every chip of one feature shares a die, so alternate functions are the same;
/// packages differ in which pins they have.
const FEATURES: &[(&str, &str, bool)] = &[
    ("stm32g030", "STM32G030", false),
    ("stm32g031", "STM32G031", false),
    ("stm32g041", "STM32G041", false),
    ("stm32g070", "STM32G070", false),
    ("stm32g071", "STM32G071", false),
    ("stm32g081", "STM32G081", false),
    ("stm32g0b1", "STM32G0B1", true),
    ("stm32g0c1", "STM32G0C1", false),
];

/// Everything known about one pin on one chip family.
#[derive(Default)]
struct PinInfo {
    /// AF number → functions, e.g. 1 → {"USART1_TX"}.
    afs: BTreeMap<u8, BTreeSet<String>>,
    /// Signals without an AF number (analog inputs, wake-up, ...).
    other: BTreeSet<String>,
    /// Package → (pad number, other pins sharing that pad).
    packages: BTreeMap<String, (String, Vec<String>)>,
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let [chips_dir] = args.as_slice() else {
        eprintln!("usage: pin-docs <stm32-data-generated/data/chips>");
        process::exit(2);
    };
    let out_dir = Path::new("src/gpio_docs");
    if !Path::new("src/gpio.rs").is_file() {
        eprintln!("run from the stm32g0xx-hal repository root");
        process::exit(2);
    }
    fs::create_dir_all(out_dir).expect("creating src/gpio_docs");

    for &(feature, prefix, port_e) in FEATURES {
        let files = chip_files(Path::new(chips_dir), prefix);
        if files.is_empty() {
            eprintln!("no {prefix}*.json in {chips_dir}");
            process::exit(1);
        }
        let pins = collect(&files);
        let path = out_dir.join(format!("{feature}.rs"));
        fs::write(&path, render(prefix, port_e, &pins)).expect("writing output");
        println!(
            "{} ({} pins, {} chip files)",
            path.display(),
            pins.len(),
            files.len()
        );
    }
}

fn chip_files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.starts_with(prefix) && name.ends_with(".json")
        })
        .collect();
    files.sort();
    files
}

/// GPIO names like "PA9" (not "PA9-BOOT0" style decorations, not power pins).
fn gpio_name(signal: &str) -> Option<String> {
    let name: String = signal
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    let mut chars = name.chars();
    let ok = chars.next() == Some('P')
        && chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.as_str().parse::<u8>().is_ok();
    ok.then_some(name)
}

fn collect(files: &[PathBuf]) -> BTreeMap<String, PinInfo> {
    let mut pins: BTreeMap<String, PinInfo> = BTreeMap::new();
    for file in files {
        let text = fs::read_to_string(file).expect("reading chip json");
        let chip: Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("parsing {}: {e}", file.display()));

        for package in chip["packages"].as_array().into_iter().flatten() {
            let name = package["package"].as_str().unwrap_or("?").to_string();
            for pad in package["pins"].as_array().into_iter().flatten() {
                let position = pad["position"].as_str().unwrap_or("?").to_string();
                let gpios: Vec<String> = pad["signals"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| gpio_name(s.as_str()?))
                    .collect();
                for gpio in &gpios {
                    let shared = gpios.iter().filter(|g| *g != gpio).cloned().collect();
                    pins.entry(gpio.clone())
                        .or_default()
                        .packages
                        .entry(name.clone())
                        .or_insert((position.clone(), shared));
                }
            }
        }

        for core in chip["cores"].as_array().into_iter().flatten() {
            for periph in core["peripherals"].as_array().into_iter().flatten() {
                let pname = periph["name"].as_str().unwrap_or("?");
                for p in periph["pins"].as_array().into_iter().flatten() {
                    let (Some(pin), Some(signal)) = (p["pin"].as_str(), p["signal"].as_str())
                    else {
                        continue;
                    };
                    let Some(pin) = gpio_name(pin) else { continue };
                    let function = format!("{pname}_{signal}");
                    let info = pins.entry(pin).or_default();
                    match p["af"].as_u64() {
                        Some(af) => {
                            info.afs.entry(af as u8).or_default().insert(function);
                        }
                        None => {
                            info.other.insert(function);
                        }
                    }
                }
            }
        }
    }
    // Pins that only appear in peripheral lists but on no package aren't usable.
    pins.retain(|_, info| !info.packages.is_empty());
    pins
}

fn doc(pin: &str, chip: &str, info: &PinInfo) -> String {
    let mut s = format!("**{pin}** on {chip}\n\n");
    if info.afs.is_empty() {
        s.push_str("No alternate functions.\n");
    } else {
        s.push_str("Alternate functions:\n");
        for (af, functions) in &info.afs {
            let list: Vec<&str> = functions.iter().map(String::as_str).collect();
            let _ = writeln!(s, "- AF{af}: {}", list.join(", "));
        }
    }
    if !info.other.is_empty() {
        let list: Vec<&str> = info.other.iter().map(String::as_str).collect();
        let _ = write!(s, "\nOther (no AF): {}\n", list.join(", "));
    }
    let packages: Vec<String> = info
        .packages
        .iter()
        .map(|(package, (position, shared))| {
            if shared.is_empty() {
                format!("{package} {position}")
            } else {
                format!("{package} {position} (shared with {})", shared.join(", "))
            }
        })
        .collect();
    let _ = write!(s, "\nPackage pins: {}\n", packages.join(" · "));
    s.push_str(
        "\nFrom stm32-data (ST's CubeMX database). Not every function has a driver in this HAL.",
    );
    s
}

fn render(chip: &str, port_e: bool, pins: &BTreeMap<String, PinInfo>) -> String {
    let mut out = format!(
        "// @generated by tools/pin-docs from stm32-data. Do not edit by hand.\n\
         // GPIO ports of {chip}, every pin documented. Included by src/gpio.rs.\n"
    );
    for (index, port) in ['A', 'B', 'C', 'D', 'E', 'F'].into_iter().enumerate() {
        if port == 'E' && !port_e {
            continue;
        }
        let lower = port.to_ascii_lowercase();
        let _ = writeln!(out, "\ngpio!(GPIO{port}, gpio{lower}, P{port}, {index}, [");
        for i in 0..16 {
            let pin = format!("P{port}{i}");
            let text = match pins.get(&pin) {
                Some(info) => doc(&pin, chip, info),
                None => format!("**{pin}** is not available on any {chip} package."),
            };
            let _ = writeln!(out, "    #[doc = {text:?}]\n    {pin}: (p{lower}{i}, {i}),");
        }
        out.push_str("]);\n");
    }
    out
}
