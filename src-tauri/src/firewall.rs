//! Windows Firewall check / one-click configuration.
//!
//! Common reasons two PCs cannot see each other that this module detects:
//! * no inbound rule for TCP/UDP 48910;
//! * the network is classified **Public** while rules only cover
//!   Private/Domain (the original scripts did exactly that);
//! * the user clicked "Cancel" on Windows' first-run prompt, which silently
//!   creates **Block** rules for the executable - block beats allow.
//!
//! The fix creates port rules for all profiles but scoped to `LocalSubnet`,
//! removes stale per-program rules and adds an allow rule for the exe.

use crate::model::PORT;
use crate::util::hidden_command;
use serde::{Deserialize, Serialize};

pub const RULE_TCP: &str = "LAN File Share (TCP-In)";
pub const RULE_UDP: &str = "LAN File Share (UDP-In)";
pub const RULE_APP: &str = "LAN File Share (App)";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct NetProfile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub category: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct FirewallStatus {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub tcp: bool,
    #[serde(default)]
    pub udp: bool,
    #[serde(default)]
    pub app: bool,
    /// Enabled inbound Block rules targeting this executable.
    #[serde(default)]
    pub block: u32,
    #[serde(default)]
    pub profiles: Vec<NetProfile>,
    /// Firewall profiles currently enabled (Domain/Private/Public).
    #[serde(default)]
    pub enabled: Vec<String>,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn powershell(script: &str) -> Result<String, String> {
    let out = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .output()
        .map_err(|e| format!("PowerShell non disponibile: {e}"))?;
    if !out.status.success() && out.stdout.is_empty() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn status() -> FirewallStatus {
    if !cfg!(windows) {
        return FirewallStatus { supported: false, ok: true, ..Default::default() };
    }
    let script = format!(
        r#"$ErrorActionPreference='SilentlyContinue'
$tcp=[bool](Get-NetFirewallRule -DisplayName {tcp} | ?{{ $_.Enabled -eq 'True' }})
$udp=[bool](Get-NetFirewallRule -DisplayName {udp} | ?{{ $_.Enabled -eq 'True' }})
$app=[bool](Get-NetFirewallRule -DisplayName {app} | ?{{ $_.Enabled -eq 'True' }})
$blk=@(Get-NetFirewallApplicationFilter -Program {exe} | Get-NetFirewallRule | ?{{ $_.Action -eq 'Block' -and $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' }}).Count
$prof=@(Get-NetConnectionProfile | %{{ @{{name=[string]$_.Name; alias=[string]$_.InterfaceAlias; category=[string]$_.NetworkCategory}} }})
$en=@(Get-NetFirewallProfile | ?{{ $_.Enabled -eq 'True' }} | %{{ [string]$_.Name }})
@{{supported=$true; tcp=$tcp; udp=$udp; app=$app; block=$blk; profiles=$prof; enabled=$en}} | ConvertTo-Json -Compress -Depth 4"#,
        tcp = ps_quote(RULE_TCP),
        udp = ps_quote(RULE_UDP),
        app = ps_quote(RULE_APP),
        exe = ps_quote(&exe_path()),
    );
    match powershell(&script).and_then(|s| {
        serde_json::from_str::<FirewallStatus>(&s).map_err(|e| format!("output inatteso: {e}: {s}"))
    }) {
        Ok(mut st) => {
            let fw_off = st.enabled.is_empty();
            st.ok = fw_off || (st.tcp && st.udp && st.block == 0);
            st
        }
        Err(e) => FirewallStatus {
            supported: true,
            error: Some(e),
            ..Default::default()
        },
    }
}

/// Creates the rules through an elevated (UAC) netsh batch.
pub fn configure() -> Result<(), String> {
    if !cfg!(windows) {
        return Ok(());
    }
    let exe = exe_path();
    // Each command is independent; `&` keeps going on failure (e.g. delete
    // of a non-existing rule).
    let cmds = [
        format!(r#"netsh advfirewall firewall delete rule name="{RULE_TCP}""#),
        format!(r#"netsh advfirewall firewall delete rule name="{RULE_UDP}""#),
        format!(r#"netsh advfirewall firewall delete rule name="{RULE_APP}""#),
        // Removes the Block rules Windows creates when the first-run prompt is dismissed.
        format!(r#"netsh advfirewall firewall delete rule name=all program="{exe}""#),
        format!(r#"netsh advfirewall firewall add rule name="{RULE_TCP}" dir=in action=allow protocol=TCP localport={PORT} profile=any remoteip=localsubnet enable=yes"#),
        format!(r#"netsh advfirewall firewall add rule name="{RULE_UDP}" dir=in action=allow protocol=UDP localport={PORT} profile=any remoteip=localsubnet enable=yes"#),
        format!(r#"netsh advfirewall firewall add rule name="{RULE_APP}" dir=in action=allow program="{exe}" profile=any remoteip=localsubnet enable=yes"#),
    ];
    let batch = cmds.join(" & ");
    let script = format!(
        "$p = Start-Process -FilePath cmd.exe -ArgumentList {} -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        ps_quote(&format!("/c {batch}"))
    );
    let out = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .output()
        .map_err(|e| e.to_string())?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("canceled") || stderr.contains("annullata") || stderr.contains("1223") {
        return Err("Operazione annullata dall'utente (UAC)".into());
    }
    let st = status();
    if st.tcp && st.udp {
        Ok(())
    } else if !stderr.trim().is_empty() {
        Err(stderr.trim().to_string())
    } else {
        Err("Le regole non risultano create: potrebbero essere bloccate da criteri di gruppo aziendali (GPO).".into())
    }
}
