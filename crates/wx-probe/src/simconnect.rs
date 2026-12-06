//! Minimal SimConnect client, dynamically bound to the sim's own SimConnect.dll.
//! Used only as a ground-truth oracle: read the real ambient weather at the
//! aircraft so we can hunt for those values in memory.

use std::ffi::c_void;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress, LoadLibraryA};

type Handle = *mut c_void;
type Hresult = i32;

const DATATYPE_FLOAT64: i32 = 4;
const PERIOD_ONCE: i32 = 1;
const OBJECT_USER: u32 = 0;
const UNUSED: u32 = 0xFFFF_FFFF;
const RECV_ID_EXCEPTION: u32 = 1;
const RECV_ID_OPEN: u32 = 2;
const RECV_ID_SIMOBJECT_DATA: u32 = 8;
const DEFINE_ID: u32 = 1;
const DEFINE_SET: u32 = 2;
const REQUEST_ID: u32 = 1;

const EVENT_FREEZE_LATLON: u32 = 10;
const EVENT_FREEZE_ALT: u32 = 11;
const EVENT_FREEZE_ATT: u32 = 12;

/// Settable datums for teleporting the user aircraft.
const SET_DATUMS: &[(&str, &str)] = &[
    ("PLANE LATITUDE", "degrees"),
    ("PLANE LONGITUDE", "degrees"),
    ("PLANE ALTITUDE", "meters"),
];

/// The datums we request, in order. Names and units are standard MSFS SimVars.
pub const DATUMS: &[(&str, &str)] = &[
    ("AMBIENT WIND X", "meters per second"),
    ("AMBIENT WIND Y", "meters per second"),
    ("AMBIENT WIND Z", "meters per second"),
    ("AMBIENT WIND VELOCITY", "knots"),
    ("AMBIENT WIND DIRECTION", "degrees"),
    ("AMBIENT TEMPERATURE", "celsius"),
    ("AMBIENT PRESSURE", "millibars"),
    ("AMBIENT DENSITY", "kilograms per cubic meter"),
    ("AMBIENT VISIBILITY", "meters"),
    ("SEA LEVEL PRESSURE", "millibars"),
    ("PLANE ALTITUDE", "meters"),
    ("PLANE LATITUDE", "degrees"),
    ("PLANE LONGITUDE", "degrees"),
];

#[repr(C)]
struct Recv {
    size: u32,
    version: u32,
    id: u32,
}

#[allow(non_snake_case)]
struct Api {
    open: unsafe extern "system" fn(*mut Handle, *const u8, Handle, u32, Handle, u32) -> Hresult,
    close: unsafe extern "system" fn(Handle) -> Hresult,
    add: unsafe extern "system" fn(Handle, u32, *const u8, *const u8, i32, f32, u32) -> Hresult,
    request:
        unsafe extern "system" fn(Handle, u32, u32, u32, i32, u32, u32, u32, u32) -> Hresult,
    next: unsafe extern "system" fn(Handle, *mut *mut Recv, *mut u32) -> Hresult,
    set: unsafe extern "system" fn(Handle, u32, u32, u32, u32, u32, *const c_void) -> Hresult,
    map_event: unsafe extern "system" fn(Handle, u32, *const u8) -> Hresult,
    transmit: unsafe extern "system" fn(Handle, u32, u32, u32, u32, u32) -> Hresult,
}

pub struct Sim {
    api: Api,
    handle: Handle,
}

impl Sim {
    /// Connect, retrying while the sim finishes initialising.
    pub fn connect(attempts: u32) -> Result<Sim, String> {
        let api = load_api()?;
        for _ in 0..attempts {
            let mut handle: Handle = std::ptr::null_mut();
            let hr = unsafe {
                (api.open)(
                    &mut handle,
                    b"wxapi-probe\0".as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if hr >= 0 && !handle.is_null() {
                let mut sim = Sim { api, handle };
                sim.define()?;
                sim.define_set();
                sim.map_events();
                return Ok(sim);
            }
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
        Err("SimConnect_Open failed after retries".into())
    }

    fn define(&mut self) -> Result<(), String> {
        for (name, unit) in DATUMS {
            let n = cstr(name);
            let u = cstr(unit);
            let hr = unsafe {
                (self.api.add)(
                    self.handle,
                    DEFINE_ID,
                    n.as_ptr(),
                    u.as_ptr(),
                    DATATYPE_FLOAT64,
                    0.0,
                    UNUSED,
                )
            };
            if hr < 0 {
                return Err(format!("AddToDataDefinition failed for {name}: 0x{hr:08x}"));
            }
        }
        Ok(())
    }

    fn define_set(&mut self) {
        for (name, unit) in SET_DATUMS {
            let n = cstr(name);
            let u = cstr(unit);
            unsafe {
                (self.api.add)(
                    self.handle,
                    DEFINE_SET,
                    n.as_ptr(),
                    u.as_ptr(),
                    DATATYPE_FLOAT64,
                    0.0,
                    UNUSED,
                );
            }
        }
    }

    fn map_events(&mut self) {
        for (id, name) in [
            (EVENT_FREEZE_LATLON, "FREEZE_LATITUDE_LONGITUDE_SET\0"),
            (EVENT_FREEZE_ALT, "FREEZE_ALTITUDE_SET\0"),
            (EVENT_FREEZE_ATT, "FREEZE_ATTITUDE_SET\0"),
        ] {
            unsafe {
                (self.api.map_event)(self.handle, id, name.as_ptr());
            }
        }
    }

    /// Teleport the user aircraft to an exact lat/lon/alt.
    pub fn set_position(&mut self, lat: f64, lon: f64, alt_m: f64) -> Result<(), String> {
        let data = [lat, lon, alt_m];
        let hr = unsafe {
            (self.api.set)(
                self.handle,
                DEFINE_SET,
                OBJECT_USER,
                0,
                0,
                (std::mem::size_of::<f64>() * 3) as u32,
                data.as_ptr() as *const c_void,
            )
        };
        if hr < 0 {
            return Err(format!("SetDataOnSimObject failed: 0x{hr:08x}"));
        }
        Ok(())
    }

    /// Freeze/unfreeze altitude and attitude only (NOT lat/lon, so a position
    /// write still applies) to keep the aircraft from falling during a jump.
    pub fn freeze_alt_att(&mut self, on: bool) {
        let v = if on { 1 } else { 0 };
        for id in [EVENT_FREEZE_ALT, EVENT_FREEZE_ATT] {
            unsafe {
                (self.api.transmit)(self.handle, OBJECT_USER, id, v, 0, 0);
            }
        }
    }

    /// Freeze/unfreeze lat/lon. Freeze only AFTER the position write (a frozen
    /// lat/lon blocks further writes); pins the aircraft while the grid settles.
    pub fn freeze_latlon(&mut self, on: bool) {
        let v = if on { 1 } else { 0 };
        unsafe {
            (self.api.transmit)(self.handle, OBJECT_USER, EVENT_FREEZE_LATLON, v, 0, 0);
        }
    }

    /// Request one snapshot and pump dispatch until it arrives.
    pub fn snapshot(&mut self, timeout_ms: u64) -> Result<Vec<f64>, String> {
        let hr = unsafe {
            (self.api.request)(
                self.handle, REQUEST_ID, DEFINE_ID, OBJECT_USER, PERIOD_ONCE, 0, 0, 0, 0,
            )
        };
        if hr < 0 {
            return Err(format!("RequestDataOnSimObject failed: 0x{hr:08x}"));
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            let mut p: *mut Recv = std::ptr::null_mut();
            let mut cb: u32 = 0;
            let hr = unsafe { (self.api.next)(self.handle, &mut p, &mut cb) };
            if hr >= 0 && !p.is_null() {
                let id = unsafe { (*p).id };
                match id {
                    RECV_ID_SIMOBJECT_DATA => {
                        return Ok(unsafe { read_data(p, DATUMS.len()) });
                    }
                    RECV_ID_EXCEPTION => return Err("SimConnect EXCEPTION on request".into()),
                    RECV_ID_OPEN => {}
                    _ => {}
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err("timed out waiting for SIMOBJECT_DATA".into())
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.api.close)(self.handle);
        }
    }
}

unsafe fn read_data(p: *mut Recv, count: usize) -> Vec<f64> {
    // Data begins after the fixed SIMOBJECT_DATA header: 3 u32 (Recv) + 7 u32.
    let base = (p as *const u8).add(40) as *const f64;
    (0..count).map(|i| *base.add(i)).collect()
}

fn load_api() -> Result<Api, String> {
    unsafe {
        let mut h = GetModuleHandleA(b"SimConnect.dll\0".as_ptr());
        if h.is_null() {
            h = LoadLibraryA(b"SimConnect.dll\0".as_ptr());
        }
        if h.is_null() {
            return Err("SimConnect.dll not loaded in process".into());
        }
        let get = |name: &[u8]| GetProcAddress(h, name.as_ptr());
        let open = get(b"SimConnect_Open\0").ok_or("no SimConnect_Open")?;
        let close = get(b"SimConnect_Close\0").ok_or("no SimConnect_Close")?;
        let add = get(b"SimConnect_AddToDataDefinition\0").ok_or("no AddToDataDefinition")?;
        let request = get(b"SimConnect_RequestDataOnSimObject\0").ok_or("no RequestData")?;
        let next = get(b"SimConnect_GetNextDispatch\0").ok_or("no GetNextDispatch")?;
        let set = get(b"SimConnect_SetDataOnSimObject\0").ok_or("no SetDataOnSimObject")?;
        let map_event =
            get(b"SimConnect_MapClientEventToSimEvent\0").ok_or("no MapClientEventToSimEvent")?;
        let transmit =
            get(b"SimConnect_TransmitClientEvent\0").ok_or("no TransmitClientEvent")?;
        Ok(Api {
            open: std::mem::transmute(open),
            close: std::mem::transmute(close),
            add: std::mem::transmute(add),
            request: std::mem::transmute(request),
            next: std::mem::transmute(next),
            set: std::mem::transmute(set),
            map_event: std::mem::transmute(map_event),
            transmit: std::mem::transmute(transmit),
        })
    }
}

fn cstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}
