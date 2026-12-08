//! The net helper's packet filters (protocol.md 6.9 step 4 and 10.7), installed by the
//! supervisor while armed and removed when disarming. Two parts, both keyed on the net
//! helper's program, [`paths::NET_PROGRAM`]:
//!
//! 1. **The bounds: Windows Filtering Platform filters** in a dynamic session, in the
//!    agent's own sublayer at the highest weight. They are exactly the plan of
//!    `hive_desktop_supervisor::filters`: soft permits for UDP on the agent's port at the
//!    tailnet address and interface with allowlisted peers, both directions, and TCP to
//!    the desk on loopback; hard blocks for everything else the helper might send or
//!    receive, IPv4 and IPv6. A hard block cannot be overridden by any other sublayer's
//!    permit, so no firewall rule elsewhere on the PC widens them. The session is dynamic:
//!    Windows deletes every filter when the supervisor closes it, and also if the service
//!    dies, so no filter outlives the process that vouches for it.
//! 2. **The admit: one Windows Firewall rule**, inbound, UDP, the agent's port, the
//!    allowlisted addresses, for that program only. Without it Windows Firewall's default
//!    inbound block drops the iPad's first packet before the WFP permits are reached.
//!    It widens nothing: the WFP blocks bound it. It is made after the filters and
//!    removed before them, and any copy left by a service that died is removed when the
//!    service starts.
//!
//! Every failure is a refusal: the caller removes whatever was made and faults with
//! `port`, and the net helper is never started.

use std::ffi::c_void;
use std::io;
use std::mem::zeroed;
use std::net::Ipv4Addr;
use std::ptr::{null, null_mut};

use hive_desktop_supervisor::filters::{Action, Filter, Layer};
use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, INetFwRules, NET_FW_ACTION_ALLOW, NET_FW_IP_PROTOCOL_UDP,
    NET_FW_PROFILE2_ALL, NET_FW_RULE_DIR_IN, NetFwPolicy2, NetFwRule,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::core::BSTR;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_FRIENDLY_NAME,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    IP_ADAPTER_UNICAST_ADDRESS_LH,
};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_BYTE_BLOB, FWP_BYTE_BLOB_TYPE, FWP_MATCH_EQUAL,
    FWP_UINT8, FWP_UINT16, FWP_UINT32, FWP_UINT64, FWPM_CONDITION_ALE_APP_ID,
    FWPM_CONDITION_IP_LOCAL_ADDRESS, FWPM_CONDITION_IP_LOCAL_INTERFACE,
    FWPM_CONDITION_IP_LOCAL_PORT, FWPM_CONDITION_IP_PROTOCOL, FWPM_CONDITION_IP_REMOTE_ADDRESS,
    FWPM_CONDITION_IP_REMOTE_PORT, FWPM_FILTER_CONDITION0, FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT,
    FWPM_FILTER0, FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6,
    FWPM_LAYER_ALE_AUTH_LISTEN_V4, FWPM_LAYER_ALE_AUTH_LISTEN_V6,
    FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6,
    FWPM_SESSION_FLAG_DYNAMIC, FWPM_SESSION0, FWPM_SUBLAYER0, FwpmEngineClose0, FwpmEngineOpen0,
    FwpmFilterAdd0, FwpmFreeMemory0, FwpmGetAppIdFromFileName0, FwpmSubLayerAdd0,
    FwpmTransactionAbort0, FwpmTransactionBegin0, FwpmTransactionCommit0,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN};
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_WINNT;
use windows_sys::core::GUID;

use super::sys::wide;
use crate::paths;

/// The agent's WFP sublayer. Made inside the dynamic session, so it goes with it.
pub const SUBLAYER: GUID = GUID::from_u128(0x5b1c_2e8a_4f3d_4c21_9a6e_8d7f_1e0b_3c42);

/// The sublayer's weight: the highest, so the agent's hard blocks are evaluated first.
const SUBLAYER_WEIGHT: u16 = u16::MAX;

/// The Windows Firewall rule's name. Every rule of this name is the agent's.
pub const FIREWALL_RULE: &str = "Hive Desktop net helper (armed)";

/// The group the rule is shown under in Windows Firewall.
const FIREWALL_GROUP: &str = "Hive Desktop";

/// The filters while armed: closing the engine handle deletes them all.
pub struct Installed {
    engine: Engine,
    firewall: bool,
}

impl Installed {
    /// Removes the firewall rule, then every WFP filter.
    pub fn remove(self) {
        if self.firewall {
            let _ = remove_firewall_rules();
        }
        drop(self.engine);
    }
}

/// Installs `plan` for the net helper at `tailnet`, then the firewall admit for `port`
/// and `allowlist`. On any error nothing is left installed.
pub fn install(
    plan: &[Filter],
    tailnet: Ipv4Addr,
    port: u16,
    allowlist: &[Ipv4Addr],
) -> io::Result<Installed> {
    let luid = interface_of(tailnet)?;
    let engine = Engine::open()?;
    engine.add(plan, luid)?;
    // From here a failure must also remove a partly made rule: `remove` does both.
    let installed = Installed {
        engine,
        firewall: true,
    };
    if let Err(e) = add_firewall_rule(port, allowlist) {
        installed.remove();
        return Err(io::Error::other(e));
    }
    Ok(installed)
}

/// The LUID of the interface that holds `addr`: the Tailscale interface, found by the
/// PC's own tailnet address rather than by a name that can differ between installs.
pub fn interface_of(addr: Ipv4Addr) -> io::Result<u64> {
    let mut size: u32 = 16 * 1024;
    for _ in 0..4 {
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        // SAFETY: the buffer is `size` bytes, 8-byte aligned; Windows writes at most
        // that many and sets `size` to what it needs when that is not enough.
        let code = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                GAA_FLAG_SKIP_ANYCAST
                    | GAA_FLAG_SKIP_MULTICAST
                    | GAA_FLAG_SKIP_DNS_SERVER
                    | GAA_FLAG_SKIP_FRIENDLY_NAME,
                null(),
                first,
                &mut size,
            )
        };
        if code == windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if code != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let mut adapter = first as *const IP_ADAPTER_ADDRESSES_LH;
        while !adapter.is_null() {
            // SAFETY: Windows filled the buffer with a list of adapters whose `Next` and
            // address pointers point inside it; the buffer outlives this loop.
            let a = unsafe { &*adapter };
            let mut unicast: *const IP_ADAPTER_UNICAST_ADDRESS_LH = a.FirstUnicastAddress;
            while !unicast.is_null() {
                // SAFETY: as above, every unicast entry is inside the buffer.
                let u = unsafe { &*unicast };
                if sockaddr_v4(u.Address.lpSockaddr) == Some(addr) {
                    // SAFETY: the LUID union is always valid as its 64-bit value.
                    return Ok(unsafe { a.Luid.Value });
                }
                unicast = u.Next;
            }
            adapter = a.Next;
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface holds the tailnet address {addr}"),
        ));
    }
    Err(io::Error::other("the interface list kept growing"))
}

/// The IPv4 address in a socket address that Windows gave, if it is one.
fn sockaddr_v4(sockaddr: *const SOCKADDR) -> Option<Ipv4Addr> {
    if sockaddr.is_null() {
        return None;
    }
    // SAFETY: a non-null socket address from GetAdaptersAddresses starts with its family.
    if unsafe { (*sockaddr).sa_family } != AF_INET {
        return None;
    }
    // SAFETY: its family says it is a SOCKADDR_IN, which is that long.
    let raw = unsafe { (*(sockaddr as *const SOCKADDR_IN)).sin_addr.S_un.S_addr };
    Some(Ipv4Addr::from(u32::from_be(raw)))
}

/// A WFP engine handle of a dynamic session.
struct Engine(HANDLE);

// SAFETY: a WFP engine handle may be used and closed from any thread.
unsafe impl Send for Engine {}

impl Engine {
    fn open() -> io::Result<Engine> {
        let mut name = wide("Hive Desktop");
        // SAFETY: an all-zero FWPM_SESSION0 is the documented default session.
        let mut session: FWPM_SESSION0 = unsafe { zeroed() };
        session.flags = FWPM_SESSION_FLAG_DYNAMIC;
        session.displayData.name = name.as_mut_ptr();
        let mut handle: HANDLE = null_mut();
        // SAFETY: every pointer is valid for the call; the name outlives it.
        let code =
            unsafe { FwpmEngineOpen0(null(), RPC_C_AUTHN_WINNT, null(), &session, &mut handle) };
        check(code)?;
        Ok(Engine(handle))
    }

    /// Adds the sublayer and every filter in one transaction.
    fn add(&self, plan: &[Filter], luid: u64) -> io::Result<()> {
        let app = AppId::of(paths::NET_PROGRAM)?;
        // SAFETY: the engine handle is open.
        check(unsafe { FwpmTransactionBegin0(self.0, 0) })?;
        let result = self.add_all(plan, luid, &app);
        let result = result.and_then(|()| {
            // SAFETY: the engine handle is open and a transaction is in progress.
            check(unsafe { FwpmTransactionCommit0(self.0) })
        });
        if result.is_err() {
            // SAFETY: as above; aborting a transaction that already ended only fails.
            unsafe { FwpmTransactionAbort0(self.0) };
        }
        result
    }

    fn add_all(&self, plan: &[Filter], luid: u64, app: &AppId) -> io::Result<()> {
        let mut name = wide("Hive Desktop net helper");
        // SAFETY: an all-zero FWPM_SUBLAYER0 is valid; the fields set below are the
        // ones WFP reads.
        let mut sublayer: FWPM_SUBLAYER0 = unsafe { zeroed() };
        sublayer.subLayerKey = SUBLAYER;
        sublayer.displayData.name = name.as_mut_ptr();
        sublayer.weight = SUBLAYER_WEIGHT;
        // SAFETY: the engine is open; the sublayer and its name outlive the call.
        check(unsafe { FwpmSubLayerAdd0(self.0, &sublayer, null_mut()) })?;
        for filter in plan {
            self.add_filter(filter, luid, app)?;
        }
        Ok(())
    }

    fn add_filter(&self, filter: &Filter, luid: u64, app: &AppId) -> io::Result<()> {
        let mut luid = luid;
        let mut conditions = vec![condition(
            FWPM_CONDITION_ALE_APP_ID,
            FWP_BYTE_BLOB_TYPE,
            Value { byteBlob: app.0 },
        )];
        if let Some(protocol) = filter.protocol {
            conditions.push(condition(
                FWPM_CONDITION_IP_PROTOCOL,
                FWP_UINT8,
                Value { uint8: protocol },
            ));
        }
        if let Some(addr) = filter.local_addr {
            conditions.push(condition(
                FWPM_CONDITION_IP_LOCAL_ADDRESS,
                FWP_UINT32,
                Value {
                    uint32: u32::from(addr),
                },
            ));
        }
        if let Some(port) = filter.local_port {
            conditions.push(condition(
                FWPM_CONDITION_IP_LOCAL_PORT,
                FWP_UINT16,
                Value { uint16: port },
            ));
        }
        if filter.tailnet_interface {
            conditions.push(condition(
                FWPM_CONDITION_IP_LOCAL_INTERFACE,
                FWP_UINT64,
                Value { uint64: &mut luid },
            ));
        }
        // Conditions on one field are ORed by WFP: any one of these addresses.
        for addr in &filter.remote_addrs {
            conditions.push(condition(
                FWPM_CONDITION_IP_REMOTE_ADDRESS,
                FWP_UINT32,
                Value {
                    uint32: u32::from(*addr),
                },
            ));
        }
        if let Some(port) = filter.remote_port {
            conditions.push(condition(
                FWPM_CONDITION_IP_REMOTE_PORT,
                FWP_UINT16,
                Value { uint16: port },
            ));
        }

        let mut name = wide(match filter.action {
            Action::Permit => "Hive Desktop net helper: permit",
            Action::Block => "Hive Desktop net helper: block",
        });
        // SAFETY: an all-zero FWPM_FILTER0 is valid; every field WFP reads is set below.
        let mut f: FWPM_FILTER0 = unsafe { zeroed() };
        f.displayData.name = name.as_mut_ptr();
        f.layerKey = layer_key(filter.layer);
        f.subLayerKey = SUBLAYER;
        f.weight.r#type = FWP_UINT8;
        f.numFilterConditions = conditions.len() as u32;
        f.filterCondition = conditions.as_mut_ptr();
        match filter.action {
            Action::Permit => {
                f.weight.Anonymous.uint8 = 15;
                f.action.r#type = FWP_ACTION_PERMIT;
            }
            Action::Block => {
                f.weight.Anonymous.uint8 = 0;
                f.action.r#type = FWP_ACTION_BLOCK;
                f.flags = FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT;
            }
        }
        let mut id = 0u64;
        // SAFETY: the engine is open; the filter, its conditions, the LUID they point
        // to, the application id and the name all outlive the call, which copies them.
        check(unsafe { FwpmFilterAdd0(self.0, &f, null_mut(), &mut id) })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by FwpmEngineOpen0 and is closed once. Closing a
        // dynamic session deletes every object it added.
        unsafe { FwpmEngineClose0(self.0) };
    }
}

type Value =
    windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0;

fn condition(
    field: GUID,
    kind: windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_DATA_TYPE,
    value: Value,
) -> FWPM_FILTER_CONDITION0 {
    FWPM_FILTER_CONDITION0 {
        fieldKey: field,
        matchType: FWP_MATCH_EQUAL,
        conditionValue:
            windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                r#type: kind,
                Anonymous: value,
            },
    }
}

fn layer_key(layer: Layer) -> GUID {
    match layer {
        Layer::ConnectV4 => FWPM_LAYER_ALE_AUTH_CONNECT_V4,
        Layer::RecvAcceptV4 => FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4,
        Layer::ListenV4 => FWPM_LAYER_ALE_AUTH_LISTEN_V4,
        Layer::ConnectV6 => FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        Layer::RecvAcceptV6 => FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6,
        Layer::ListenV6 => FWPM_LAYER_ALE_AUTH_LISTEN_V6,
    }
}

/// A program's WFP application id, freed when dropped.
struct AppId(*mut FWP_BYTE_BLOB);

impl AppId {
    fn of(program: &str) -> io::Result<AppId> {
        let path = wide(program);
        let mut blob: *mut FWP_BYTE_BLOB = null_mut();
        // SAFETY: the path is NUL-terminated and outlives the call; `blob` is a valid
        // out pointer that WFP fills with memory freed by FwpmFreeMemory0.
        check(unsafe { FwpmGetAppIdFromFileName0(path.as_ptr(), &mut blob) })?;
        Ok(AppId(blob))
    }
}

impl Drop for AppId {
    fn drop(&mut self) {
        let mut p = self.0 as *mut c_void;
        // SAFETY: the blob was allocated by WFP and is freed once.
        unsafe { FwpmFreeMemory0(&mut p) };
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

// ---- the firewall admit ----------------------------------------------------------------

/// COM, initialised on this thread for as long as it is held.
struct Com(bool);

impl Com {
    fn init() -> Com {
        // SAFETY: no pointers; a thread already in another apartment gets
        // RPC_E_CHANGED_MODE and keeps working in it, which is fine for these calls.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Com(hr.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs the successful CoInitializeEx above, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn rules() -> windows::core::Result<INetFwRules> {
    // SAFETY: COM is initialised by the caller; the class is Windows Firewall's own.
    let policy: INetFwPolicy2 =
        unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)? };
    // SAFETY: a valid policy object.
    unsafe { policy.Rules() }
}

fn add_firewall_rule(port: u16, allowlist: &[Ipv4Addr]) -> windows::core::Result<()> {
    let _com = Com::init();
    let rules = rules()?;
    remove_named(&rules)?;
    let remote = allowlist
        .iter()
        .map(Ipv4Addr::to_string)
        .collect::<Vec<_>>()
        .join(",");
    // SAFETY: COM is initialised; every call below is on a valid rule object with
    // values made here.
    unsafe {
        let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        rule.SetName(&BSTR::from(FIREWALL_RULE))?;
        rule.SetDescription(&BSTR::from(
            "Made by the HiveDesktop service while armed and removed when it disarms. \
             Lets the enrolled devices reach the net helper's UDP port.",
        ))?;
        rule.SetGrouping(&BSTR::from(FIREWALL_GROUP))?;
        rule.SetApplicationName(&BSTR::from(paths::NET_PROGRAM))?;
        rule.SetProtocol(NET_FW_IP_PROTOCOL_UDP.0)?;
        rule.SetLocalPorts(&BSTR::from(port.to_string()))?;
        rule.SetRemoteAddresses(&BSTR::from(remote))?;
        rule.SetDirection(NET_FW_RULE_DIR_IN)?;
        rule.SetAction(NET_FW_ACTION_ALLOW)?;
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetEnabled(VARIANT_TRUE)?;
        rules.Add(&rule)?;
    }
    Ok(())
}

/// Removes every firewall rule of the agent's name: on disarm, and at service start for a
/// copy left by a service that died while armed.
pub fn remove_firewall_rules() -> windows::core::Result<()> {
    let _com = Com::init();
    remove_named(&rules()?)
}

fn remove_named(rules: &INetFwRules) -> windows::core::Result<()> {
    let name = BSTR::from(FIREWALL_RULE);
    // `Remove` takes one rule of the name at a time; a bounded loop, in case several
    // were left.
    for _ in 0..64 {
        // SAFETY: a valid rules collection and name.
        if unsafe { rules.Item(&name) }.is_err() {
            return Ok(());
        }
        // SAFETY: as above.
        unsafe { rules.Remove(&name)? };
    }
    Err(windows::core::Error::from_hresult(windows::core::HRESULT(
        0x8007_00B7_u32 as i32, // ERROR_ALREADY_EXISTS: rules keep coming back
    )))
}
