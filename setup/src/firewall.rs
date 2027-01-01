//! The two inbound rules for the host, through the Windows Firewall interface. Rules that are
//! there and right are left alone, so an update doesn't touch the firewall at all.
use windows::core::{Interface, BSTR};
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_DISPATCH};

const TCP: i32 = 6;
const UDP: i32 = 17;
/// Paired devices reach the host here (TLS, token-authenticated) and stream over UDP.
/// Direct connections from outside (secpar_host_core::outside), and this network's devices.
const PORTS: &str = "48997,48999";

/// Makes sure the rules called `name` let devices reach `program`. True when it changed something.
pub fn allow(name: &str, program: &str) -> Result<bool, String> {
    with_rules(|rules| {
        let found = named(rules, name)?;
        let right = |protocol| found.iter().filter(|rule| fits(rule, program, protocol).unwrap_or(false)).count() == 1;
        if found.len() == 2 && right(TCP) && right(UDP) {
            return Ok(false);
        }
        for _ in &found {
            unsafe { rules.Remove(&BSTR::from(name))? };
        }
        for protocol in [TCP, UDP] {
            let rule: INetFwRule = unsafe { CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)? };
            unsafe {
                rule.SetName(&BSTR::from(name))?;
                rule.SetApplicationName(&BSTR::from(program))?;
                rule.SetProtocol(protocol)?;
                if protocol == TCP {
                    rule.SetLocalPorts(&BSTR::from(PORTS))?;
                }
                rule.SetDirection(NET_FW_RULE_DIR_IN)?;
                rule.SetAction(NET_FW_ACTION_ALLOW)?;
                rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
                rule.SetEnabled(true.into())?;
                rules.Add(&rule)?;
            }
        }
        Ok(true)
    })
}

pub fn remove(name: &str) -> Result<(), String> {
    with_rules(|rules| {
        for _ in named(rules, name)? {
            unsafe { rules.Remove(&BSTR::from(name))? };
        }
        Ok(())
    })
}

fn with_rules<T>(work: impl FnOnce(&INetFwRules) -> windows::core::Result<T>) -> Result<T, String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| {
            let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            work(&policy.Rules()?)
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.map_err(|e| format!("{:#010x}", e.code().0))
    }
}

/// Every rule called `name`. Several can share a name, and asking for it by name finds only one.
fn named(rules: &INetFwRules, name: &str) -> windows::core::Result<Vec<INetFwRule>> {
    let mut found = Vec::new();
    unsafe {
        let all: IEnumVARIANT = rules._NewEnum()?.cast()?;
        loop {
            let mut item = [VARIANT::default()];
            let mut count = 0;
            if all.Next(&mut item, &mut count).is_err() || count == 0 {
                break;
            }
            let inner = &item[0].Anonymous.Anonymous;
            if inner.vt == VT_DISPATCH {
                if let Some(rule) = inner.Anonymous.pdispVal.as_ref().and_then(|d| d.cast::<INetFwRule>().ok()) {
                    if rule.Name().is_ok_and(|n| n.to_string() == name) {
                        found.push(rule);
                    }
                }
            }
            let _ = VariantClear(&mut item[0]);
        }
    }
    Ok(found)
}

fn fits(rule: &INetFwRule, program: &str, protocol: i32) -> windows::core::Result<bool> {
    unsafe {
        let ports = rule.LocalPorts().map(|p| p.to_string()).unwrap_or_default();
        Ok(rule.Enabled()?.as_bool()
            && rule.Protocol()? == protocol
            && rule.Direction()? == NET_FW_RULE_DIR_IN
            && rule.Action()? == NET_FW_ACTION_ALLOW
            && rule.Profiles()? == NET_FW_PROFILE2_ALL.0
            && rule.ApplicationName()?.to_string().eq_ignore_ascii_case(program)
            && if protocol == TCP { ports.split(',').map(str::trim).eq(PORTS.split(',')) } else { ports.is_empty() || ports == "*" })
    }
}
