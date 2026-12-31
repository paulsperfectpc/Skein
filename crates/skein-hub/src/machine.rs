//! What this computer looks like to an AI model: memory, processor and graphics card.

use std::fmt;
use std::process::Command;

use crate::server_model::{total_memory, Model, GIB, MODELS};

pub struct Machine {
    processor: String,
    threads: usize,
    memory: Option<u64>,
    graphics: Option<Graphics>,
}

enum Graphics {
    /// Works with the memory of the computer, like in every Mac with an Apple processor.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    BuiltIn,
    Card(String, u64),
}

/// 15.5 is a machine that was sold with 16.
fn gb(bytes: u64) -> u64 {
    bytes.div_ceil(GIB)
}

impl fmt::Display for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.processor)?;
        if let Some(memory) = self.memory {
            write!(f, ", {} GB of memory", gb(memory))?;
        }
        match &self.graphics {
            Some(Graphics::Card(name, memory)) => write!(f, ", {name} with {} GB", gb(*memory)),
            _ => Ok(()),
        }
    }
}

impl Machine {
    pub fn look() -> Self {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let (name, graphics) = parts();
        let processor = name.filter(|n| !n.is_empty()).unwrap_or_else(|| format!("processor with {threads} threads"));
        Self { processor, threads, memory: total_memory(), graphics }
    }

    pub fn threads(&self) -> usize {
        self.threads
    }

    pub fn memory(&self) -> Option<u64> {
        self.memory
    }

    /// For tests.
    pub fn with(memory_gb: u64, threads: usize) -> Self {
        Self { processor: "Test processor".into(), threads, memory: Some(memory_gb * GIB), graphics: None }
    }

    /// The best of our models that should run well. How well it does, only a real note tells.
    pub fn model(&self) -> Option<&'static Model> {
        MODELS.iter().find(|m| {
            let (built_in, card) = match &self.graphics {
                Some(Graphics::BuiltIn) => (true, 0),
                Some(Graphics::Card(_, memory)) => (false, *memory),
                None => (false, 0),
            };
            card >= m.card || (self.memory.is_some_and(|has| has >= m.memory) && (built_in || self.threads >= m.threads))
        })
    }
}

pub(crate) fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd.output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "macos")]
fn parts() -> (Option<String>, Option<Graphics>) {
    // Ollama does not use the graphics of a Mac with an Intel processor.
    (output("sysctl", &["-n", "machdep.cpu.brand_string"]), cfg!(target_arch = "aarch64").then_some(Graphics::BuiltIn))
}

#[cfg(target_os = "linux")]
fn parts() -> (Option<String>, Option<Graphics>) {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let name = info.lines().find_map(|l| l.strip_prefix("model name")?.split_once(':')).map(|(_, n)| n.trim().to_string());
    let nvidia = output("nvidia-smi", &["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"]);
    let amd = std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().filter_map(|card| {
        let memory = std::fs::read_to_string(card.path().join("device/mem_info_vram_total")).ok()?;
        Some(("AMD graphics".to_string(), memory.trim().parse().ok()?))
    });
    (name, largest(nvidia_cards(&nvidia.unwrap_or_default()).into_iter().chain(amd)))
}

#[cfg(windows)]
fn parts() -> (Option<String>, Option<Graphics>) {
    // The usual question for the graphics card, Win32_VideoController, never says more than 4 GB.
    const ASK: &str = r"(Get-CimInstance Win32_Processor | Select-Object -First 1).Name
Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -ErrorAction SilentlyContinue |
  ForEach-Object { [string]$_.DriverDesc + '|' + [string]$_.'HardwareInformation.qwMemorySize' }
exit 0";
    let said = output("powershell", &["-NoProfile", "-NonInteractive", "-Command", ASK]).unwrap_or_default();
    (said.lines().next().map(|n| n.trim().to_string()), largest(windows_cards(&said)))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn parts() -> (Option<String>, Option<Graphics>) {
    (None, None)
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn largest(cards: impl IntoIterator<Item = (String, u64)>) -> Option<Graphics> {
    // Less than that is the picture for the screen, not a card that can run a model.
    cards.into_iter().filter(|c| c.1 >= 2 * GIB).max_by_key(|c| c.1).map(|(name, memory)| Graphics::Card(name, memory))
}

/// `NVIDIA GeForce RTX 4070, 12282`, in MiB.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn nvidia_cards(said: &str) -> Vec<(String, u64)> {
    let card = |line: &str| {
        let (name, mib) = line.rsplit_once(',')?;
        Some((name.trim().to_string(), mib.trim().parse::<u64>().ok()? * 1024 * 1024))
    };
    said.lines().filter_map(card).collect()
}

/// `AMD Radeon RX 7800 XT|17163091968`, in bytes.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_cards(said: &str) -> Vec<(String, u64)> {
    let card = |line: &str| line.rsplit_once('|').and_then(|(name, bytes)| Some((name.trim().to_string(), bytes.trim().parse().ok()?)));
    said.lines().filter_map(card).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_gets_the_model_it_can_run() {
        let model = |memory: f64, threads, graphics| {
            let memory = Some((memory * GIB as f64) as u64);
            Machine { processor: "x".into(), threads, memory, graphics }.model().map(|m| m.name)
        };
        let card = |said: &str| largest(windows_cards(said));
        assert_eq!(model(8.0, 8, Some(Graphics::BuiltIn)), Some("qwen3:1.7b"), "a small Mac");
        assert_eq!(model(16.0, 4, Some(Graphics::BuiltIn)), Some("gemma4:e2b"));
        assert_eq!(model(15.5, 16, None), Some("gemma4:e2b"));
        assert_eq!(model(15.5, 4, None), Some("qwen3:1.7b"), "much memory, slow processor");
        assert_eq!(model(7.7, 2, None), None);
        assert_eq!(model(7.7, 2, card("NVIDIA GeForce RTX 4060|8585740288")), Some("gemma4:e2b"), "the card does it alone");
        assert_eq!(model(7.7, 2, card("NVIDIA GeForce RTX 2060|6442450944")), Some("qwen3:4b"), "a smaller card");
        assert_eq!(model(3.8, 2, card("Intel(R) UHD Graphics|1073741824\nMicrosoft Remote Display Adapter|")), None);
    }

    #[test]
    fn it_reads_what_the_systems_say() {
        let cards = nvidia_cards("NVIDIA GeForce RTX 3050, 4096\nNVIDIA GeForce RTX 4070, 12282\n");
        let machine = Machine { processor: "AMD Ryzen 7 5800X".into(), threads: 16, memory: Some(33_500_000_000), graphics: largest(cards) };
        assert_eq!(machine.to_string(), "AMD Ryzen 7 5800X, 32 GB of memory, NVIDIA GeForce RTX 4070 with 12 GB");
        assert!(!Machine::look().to_string().is_empty());
    }
}
