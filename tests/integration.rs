//! Integration tests against an in-process mock TR-369 UDS Broker and live HTTP/HTTPS server.

use dot1os_ui::config::Config;
use dot1os_ui::http::{AppState, serve};
use dot1os_ui::metrics::MetricsCollector;
use dot1os_ui::tls;
use dot1os_ui::usp::pb::{self, Value, Writer};
use dot1os_ui::usp::{OperateOutcome, UspBridge, UspError, uds};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn temp_path(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "dot1os-ui-test-{name}-{}-{nanos}",
        std::process::id()
    ))
}

fn wrap_usp(from: &str, to: &str, id: &str, ty: u64, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut msg = Writer::default();
    msg.msg(1, |h| {
        h.str(1, id).uint(2, ty);
    })
    .msg(2, body);
    let mut rec = Writer::default();
    rec.str(1, "1.3").str(2, to).str(3, from).msg(7, |n| {
        n.bytes(2, &msg.buf);
    });
    rec.buf
}

#[derive(Default)]
struct MockState {
    values: BTreeMap<String, String>,
    denied_prefixes: Vec<String>,
    unsupported_prefixes: Vec<String>,
    force_error: Option<(u32, String)>,
    drop_op_complete: bool,
    last_set_batch_len: usize,
    set_count: usize,
    add_count: usize,
    delete_count: usize,
}

fn spawn_mock_broker(state: Arc<Mutex<MockState>>) -> (PathBuf, Arc<AtomicBool>) {
    let sock_path = temp_path("broker.sock");
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let sock_rm = sock_path.clone();

    thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let st = Arc::clone(&state);
                    let stop_conn = Arc::clone(&stop_c);
                    thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let Ok(hello) = uds::recv(&mut stream) else {
                            return;
                        };
                        let peer = hello
                            .into_iter()
                            .find(|(t, _)| *t == uds::HANDSHAKE)
                            .map(|(_, v)| String::from_utf8_lossy(&v).into_owned())
                            .unwrap_or_default();
                        if uds::send(&mut stream, &[(uds::HANDSHAKE, b"os::mock-gw")]).is_err() {
                            return;
                        }
                        while !stop_conn.load(Ordering::Relaxed) {
                            let tlvs = match uds::recv(&mut stream) {
                                Ok(t) => t,
                                Err(e)
                                    if e.kind() == std::io::ErrorKind::WouldBlock
                                        || e.kind() == std::io::ErrorKind::TimedOut =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            };
                            for (t, v) in tlvs {
                                if t != uds::RECORD {
                                    continue;
                                }
                                handle_mock_record(&mut stream, &peer, &v, &st);
                            }
                        }
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        let _ = fs::remove_file(&sock_rm);
    });

    (sock_path, stop)
}

fn match_path(pattern: &str, candidate: &str) -> bool {
    if !pattern.contains('*') {
        if pattern.ends_with('.') {
            return candidate.starts_with(pattern);
        }
        return candidate == pattern;
    }
    let p_parts: Vec<&str> = pattern.split('.').collect();
    let c_parts: Vec<&str> = candidate.split('.').collect();
    if p_parts.len() != c_parts.len() {
        return false;
    }
    p_parts
        .iter()
        .zip(c_parts.iter())
        .all(|(p, c)| *p == "*" || p == c)
}

fn handle_mock_record(
    stream: &mut UnixStream,
    peer: &str,
    raw: &[u8],
    state: &Arc<Mutex<MockState>>,
) {
    let rec = pb::fields(raw).unwrap();
    let nsc = pb::fields(pb::get(&rec, 7).unwrap().bytes()).unwrap();
    let msg = pb::fields(pb::get(&nsc, 2).unwrap().bytes()).unwrap();
    let hdr = pb::fields(pb::get(&msg, 1).unwrap().bytes()).unwrap();
    let id = pb::get(&hdr, 1).unwrap().str().to_string();
    let ty = pb::get(&hdr, 2).map(Value::uint).unwrap_or(0);
    let body = pb::fields(pb::get(&msg, 2).unwrap().bytes()).unwrap();
    let req = pb::fields(pb::get(&body, 1).unwrap().bytes()).unwrap();

    let forced = state.lock().unwrap().force_error.clone();
    if let Some((code, msg_txt)) = forced {
        let out = wrap_usp("os::mock-gw", peer, &id, 0, |b| {
            b.msg(3, |e| {
                e.fixed32(1, code).str(2, &msg_txt);
            });
        });
        let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        return;
    }

    match ty {
        // GET
        1 => {
            let g = pb::fields(pb::get(&req, 1).unwrap().bytes()).unwrap();
            let paths: Vec<&str> = pb::all(&g, 1).map(Value::str).collect();
            let st = state.lock().unwrap();
            let out = wrap_usp("os::mock-gw", peer, &id, 2, |b| {
                b.msg(2, |r| {
                    r.msg(1, |gr| {
                        for p in paths {
                            gr.msg(1, |rpr| {
                                rpr.str(1, p);
                                if st.denied_prefixes.iter().any(|d| p.starts_with(d)) {
                                    rpr.fixed32(2, 7006).str(3, "permission denied");
                                    return;
                                }
                                if st.unsupported_prefixes.iter().any(|u| p.starts_with(u)) {
                                    rpr.fixed32(2, 7026).str(3, "not supported");
                                    return;
                                }
                                let mut by_obj: BTreeMap<String, Vec<(String, String)>> =
                                    BTreeMap::new();
                                for (k, v) in &st.values {
                                    if match_path(p, k)
                                        && let Some(dot) = k.rfind('.')
                                    {
                                        by_obj
                                            .entry(k[..=dot].to_string())
                                            .or_default()
                                            .push((k[dot + 1..].to_string(), v.clone()));
                                    }
                                }
                                for (obj, kvs) in by_obj {
                                    rpr.msg(4, |res| {
                                        res.str(1, &obj);
                                        for (k, v) in kvs {
                                            res.entry(2, &k, &v);
                                        }
                                    });
                                }
                            });
                        }
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        }
        // SET
        4 => {
            let s = pb::fields(pb::get(&req, 4).unwrap().bytes()).unwrap();
            let mut st = state.lock().unwrap();
            let objs: Vec<_> = pb::all(&s, 2).collect();
            st.last_set_batch_len = objs.len();
            st.set_count += 1;
            let mut results = Vec::new();
            for o in objs {
                let uo = pb::fields(o.bytes()).unwrap();
                let path = pb::get(&uo, 1).unwrap().str().to_string();
                if st.denied_prefixes.iter().any(|d| path.starts_with(d)) {
                    results.push((path, false));
                    continue;
                }
                for ps in pb::all(&uo, 2) {
                    let psf = pb::fields(ps.bytes()).unwrap();
                    let k = pb::get(&psf, 1).unwrap().str();
                    let v = pb::get(&psf, 2).map(Value::str).unwrap_or("");
                    st.values.insert(format!("{path}{k}"), v.to_string());
                }
                results.push((path, true));
            }
            let out = wrap_usp("os::mock-gw", peer, &id, 5, |b| {
                b.msg(2, |r| {
                    r.msg(4, |sr| {
                        for (path, ok) in results {
                            sr.msg(1, |uor| {
                                uor.str(1, &path).msg(2, |st_w| {
                                    if ok {
                                        st_w.msg(2, |_| {});
                                    } else {
                                        st_w.msg(1, |f| {
                                            f.fixed32(1, 7006).str(2, "denied");
                                        });
                                    }
                                });
                            });
                        }
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        }
        // OPERATE (async with interleaved unrelated notify!)
        6 => {
            let op = pb::fields(pb::get(&req, 7).unwrap().bytes()).unwrap();
            let cmd = pb::get(&op, 1).unwrap().str().to_string();
            let cmd_key = pb::get(&op, 2).unwrap().str().to_string();
            let op_resp = wrap_usp("os::mock-gw", peer, &id, 7, |b| {
                b.msg(2, |r| {
                    r.msg(7, |o| {
                        o.msg(1, |res| {
                            res.str(1, &cmd).str(2, "Device.LocalAgent.Request.1");
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &op_resp)]);

            if state.lock().unwrap().drop_op_complete {
                return;
            }

            // Interleaved unrelated OperationComplete with a different command_key.
            let noise = wrap_usp("os::mock-gw", peer, "notify-noise", 3, |b| {
                b.msg(1, |r| {
                    r.msg(8, |n| {
                        n.str(1, "sub-1").msg(7, |oc| {
                            oc.str(1, "Device.Other.")
                                .str(2, "Other()")
                                .str(3, "wrong-key")
                                .msg(4, |oa| {
                                    oa.entry(1, "Status", "Noise");
                                });
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &noise)]);

            // Matching OperationComplete for this request's command_key.
            let complete = wrap_usp("os::mock-gw", peer, "notify-ok", 3, |b| {
                b.msg(1, |r| {
                    r.msg(8, |n| {
                        n.str(1, "sub-direct").msg(7, |oc| {
                            oc.str(1, "Device.IP.Diagnostics.")
                                .str(2, "IPPing()")
                                .str(3, &cmd_key)
                                .msg(4, |oa| {
                                    oa.entry(1, "Status", "Success")
                                        .entry(1, "SuccessCount", "4")
                                        .entry(1, "AverageResponseTime", "12");
                                });
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &complete)]);
        }
        // ADD
        8 => {
            let mut st = state.lock().unwrap();
            st.add_count += 1;
            let a = pb::fields(pb::get(&req, 5).unwrap().bytes()).unwrap();
            let co = pb::fields(pb::get(&a, 2).unwrap().bytes()).unwrap();
            let table = pb::get(&co, 1).unwrap().str().to_string();
            let new_row = format!("{table}{}.", st.add_count);
            let out = wrap_usp("os::mock-gw", peer, &id, 9, |b| {
                b.msg(2, |r| {
                    r.msg(5, |ar| {
                        ar.msg(1, |cor| {
                            cor.str(1, &table).msg(2, |st_w| {
                                st_w.msg(2, |ok| {
                                    ok.str(1, &new_row);
                                });
                            });
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        }
        // DELETE
        10 => {
            let mut st = state.lock().unwrap();
            st.delete_count += 1;
            let d = pb::fields(pb::get(&req, 6).unwrap().bytes()).unwrap();
            let path = pb::get(&d, 2).unwrap().str().to_string();
            let out = wrap_usp("os::mock-gw", peer, &id, 11, |b| {
                b.msg(2, |r| {
                    r.msg(6, |dr| {
                        dr.msg(1, |dor| {
                            dor.str(1, &path).msg(2, |st_w| {
                                st_w.msg(2, |ok| {
                                    ok.str(1, &path);
                                });
                            });
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        }
        // GET_SUPPORTED_DM
        12 => {
            let g = pb::fields(pb::get(&req, 2).unwrap().bytes()).unwrap();
            let path = pb::get(&g, 1).unwrap().str().to_string();
            let out = wrap_usp("os::mock-gw", peer, &id, 13, |b| {
                b.msg(2, |r| {
                    r.msg(2, |dm| {
                        dm.msg(1, |item| {
                            item.str(1, &path).msg(5, |so| {
                                so.str(1, "Device.DeviceInfo.")
                                    .uint(2, 0)
                                    .bool(3, false)
                                    .msg(6, |p| {
                                        p.str(1, "ModelName").bool(2, false).uint(3, 8);
                                    })
                                    .msg(6, |p| {
                                        p.str(1, "Password").bool(2, true).uint(3, 8);
                                    })
                                    .msg(4, |c| {
                                        c.str(1, "Reboot()").str(2, "Cause").uint(4, 2);
                                    })
                                    .msg(5, |ev| {
                                        ev.str(1, "Boot!").str(2, "Cause");
                                    });
                            });
                            item.msg(5, |so| {
                                so.str(1, "Device.QoS.").uint(2, 0).bool(3, false);
                            });
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        }
        // GET_INSTANCES
        14 => {
            let g = pb::fields(pb::get(&req, 3).unwrap().bytes()).unwrap();
            let path = pb::get(&g, 1).unwrap().str().to_string();
            let out = wrap_usp("os::mock-gw", peer, &id, 15, |b| {
                b.msg(2, |r| {
                    r.msg(3, |gi| {
                        gi.msg(1, |item| {
                            item.str(1, &path).msg(4, |cur| {
                                cur.str(1, "Device.IP.Interface.1.")
                                    .entry(2, "Alias", "lan");
                            });
                        });
                    });
                });
            });
            let _ = uds::send(stream, &[(uds::RECORD, &out)]);
        }
        _ => {}
    }
}

fn seeded_state() -> Arc<Mutex<MockState>> {
    let mut vals = BTreeMap::new();
    vals.insert("Device.DeviceInfo.Manufacturer".into(), "ispx".into());
    vals.insert("Device.DeviceInfo.ModelName".into(), "LabRouter".into());
    vals.insert("Device.DeviceInfo.SerialNumber".into(), "SN12345".into());
    vals.insert("Device.DeviceInfo.SoftwareVersion".into(), "0.4.0".into());
    vals.insert("Device.DeviceInfo.FriendlyName".into(), "Home".into());
    vals.insert("Device.DeviceInfo.UpTime".into(), "3600".into());
    vals.insert(
        "Device.DeviceInfo.ProcessStatus.CPUUsage".into(),
        "14".into(),
    );
    vals.insert(
        "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.1.Name".into(),
        "wifi0-temp".into(),
    );
    vals.insert(
        "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.1.Value".into(),
        "62".into(),
    );
    vals.insert(
        "Device.DeviceInfo.TemperatureStatus.TemperatureSensor.1.Status".into(),
        "Enabled".into(),
    );
    vals.insert(
        "Device.DeviceInfo.MemoryStatus.Total".into(),
        "262144".into(),
    );
    vals.insert(
        "Device.DeviceInfo.MemoryStatus.Free".into(),
        "196608".into(),
    );
    vals.insert("Device.Ethernet.Interface.1.Name".into(), "lan1".into());
    vals.insert(
        "Device.Ethernet.Interface.1.Alias".into(),
        "cpe-LAN 1".into(),
    );
    vals.insert("Device.Ethernet.Interface.1.Status".into(), "Up".into());
    vals.insert("Device.Ethernet.Interface.2.Name".into(), "wifi0".into());
    vals.insert(
        "Device.Ethernet.Interface.2.Alias".into(),
        "cpe-18000000.wifi".into(),
    );
    vals.insert(
        "Device.Ethernet.Interface.2.Status".into(),
        "NotPresent".into(),
    );
    vals.insert(
        "Device.DHCPv4.Server.Pool.1.Client.1.Chaddr".into(),
        "3c:f7:5d:aa:bb:cc".into(),
    );
    vals.insert(
        "Device.DHCPv4.Server.Pool.1.Client.1.IPv4Address.1.IPAddress".into(),
        "192.168.1.120".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.X_ISPX-CO_Role".into(),
        "Controller".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.1.ID".into(),
        "02:00:00:00:00:01".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.ID".into(),
        "3e:f7:5d:aa:bb:cc".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.Manufacturer".into(),
        "Linksys".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.ManufacturerModel".into(),
        "WHW03v2".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.X_ISPX-CO_MeshState".into(),
        "Connected".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.BackhaulMediaType".into(),
        "5GHz".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.BackhaulPHYRate".into(),
        "866".into(),
    );
    vals.insert(
        "Device.WiFi.DataElements.Network.Device.2.MultiAPDevice.Backhaul.Stats.SignalStrength"
            .into(),
        "110".into(),
    );
    vals.insert(
        "Device.SoftwareModules.ExecEnv.1.AllocatedDiskSpace".into(),
        "8192".into(),
    );
    vals.insert(
        "Device.SoftwareModules.ExecEnv.1.AvailableDiskSpace".into(),
        "4096".into(),
    );
    vals.insert(
        "Device.DeviceInfo.Password".into(),
        "top-secret-value".into(),
    );
    vals.insert("Device.Time.Status".into(), "Synchronized".into());
    vals.insert(
        "Device.Time.Client.1.ServerInUse".into(),
        "pool.ntp.org".into(),
    );
    vals.insert(
        "Device.DeviceInfo.VendorLogFile.1.Name".into(),
        "system".into(),
    );
    vals.insert(
        "Device.DeviceInfo.VendorLogFile.1.X_ISPX-CO_Content".into(),
        "boot ok\n\x1b[31malert\x1b[0m line".into(),
    );
    vals.insert("Device.DNS.Relay.Enable".into(), "true".into());
    vals.insert("Device.DNS.Relay.Status".into(), "Enabled".into());
    vals.insert("Device.DNS.Relay.ForwardNumberOfEntries".into(), "2".into());
    vals.insert(
        "Device.WiFi.SSID.1.SSID".into(),
        "Home<script>alert(1)</script>".into(),
    );
    vals.insert("Device.WiFi.SSID.1.Status".into(), "Up".into());
    vals.insert("Device.WiFi.SSID.1.Enable".into(), "true".into());
    vals.insert(
        "Device.WiFi.AccessPoint.1.SSIDReference".into(),
        "Device.WiFi.SSID.1".into(),
    );
    vals.insert("Device.WiFi.AccessPoint.1.Enable".into(), "true".into());
    vals.insert(
        "Device.WiFi.AccessPoint.1.Security.ModeEnabled".into(),
        "WPA3-Personal-Transition".into(),
    );
    vals.insert(
        "Device.SoftwareModules.ExecutionUnit.1.Name".into(),
        "dns-guard".into(),
    );
    vals.insert(
        "Device.SoftwareModules.ExecutionUnit.1.Status".into(),
        "Active".into(),
    );
    vals.insert(
        "Device.SoftwareModules.ExecutionUnit.1.X_ISPX-CO_Marked".into(),
        "true".into(),
    );
    vals.insert(
        "Device.SoftwareModules.ExecutionUnit.1.X_ISPX-CO_MarkedReasons".into(),
        "dns-inspect".into(),
    );
    Arc::new(Mutex::new(MockState {
        values: vals,
        denied_prefixes: vec!["Device.LocalAgent.Controller.".into()],
        unsupported_prefixes: vec!["Device.LEDs.".into(), "Device.Hosts.".into()],
        ..Default::default()
    }))
}

fn http_req(addr: std::net::SocketAddr, raw: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn split_http(resp: &str) -> (&str, &str) {
    resp.split_once("\r\n\r\n").unwrap_or((resp, ""))
}

#[test]
fn usp_async_operate_matches_command_key_and_handles_errors() {
    let mock = seeded_state();
    let (sock, stop) = spawn_mock_broker(Arc::clone(&mock));
    let bridge = UspBridge::new(
        Some(sock.to_str().unwrap().into()),
        "os::ui-test".into(),
        Duration::from_secs(0),
        Duration::from_secs(3),
    );

    let res = bridge
        .operate("Device.IP.Diagnostics.IPPing()", &[("Host", "1.1.1.1")])
        .unwrap();
    match res {
        OperateOutcome::Completed { outputs } => {
            assert!(outputs.contains(&("Status".into(), "Success".into())));
            assert!(outputs.contains(&("SuccessCount".into(), "4".into())));
        }
        other => panic!("unexpected operate outcome: {other:?}"),
    }

    // Per-path partial errors (7006 denied, 7026 unsupported) keep valid sibling results.
    {
        let mut st = mock.lock().unwrap();
        st.denied_prefixes
            .push("Device.LocalAgent.Controller.".into());
        st.unsupported_prefixes.push("Device.NonExistent.".into());
    }
    let partial = bridge
        .get(&[
            "Device.DeviceInfo.ModelName",
            "Device.LocalAgent.Controller.",
            "Device.NonExistent.",
        ])
        .unwrap();
    assert_eq!(partial.len(), 3);
    assert!(partial[0].error.is_none());
    assert!(
        partial[0]
            .params
            .iter()
            .any(|(k, v)| k == "Device.DeviceInfo.ModelName" && v == "LabRouter")
    );
    assert_eq!(partial[1].error.as_ref().map(|(c, _)| *c), Some(7006));
    assert_eq!(partial[2].error.as_ref().map(|(c, _)| *c), Some(7026));

    // Force 7003 and 7005 error codes.
    mock.lock().unwrap().force_error = Some((7003, "response exceeds maximum size".into()));
    let err = bridge.get(&["Device."]).unwrap_err();
    assert!(err.is_rate_or_size_limit());

    mock.lock().unwrap().force_error = Some((7005, "daily flash write budget exceeded".into()));
    let err = bridge
        .set(&[("Device.DeviceInfo.", &[("FriendlyName", "x")])])
        .unwrap_err();
    assert!(err.is_budget_exceeded());
    assert!(matches!(err, UspError::Usp { code: 7005, .. }));

    // Pending outcome when OperationComplete does not arrive before operate_timeout.
    {
        let mut st = mock.lock().unwrap();
        st.force_error = None;
        st.drop_op_complete = true;
    }
    let pending_bridge = UspBridge::new(
        Some(sock.to_str().unwrap().into()),
        "os::ui-pending".into(),
        Duration::from_secs(0),
        Duration::from_millis(150),
    );
    let pending = pending_bridge
        .operate("Device.IP.Diagnostics.IPPing()", &[("Host", "1.1.1.1")])
        .unwrap();
    assert_eq!(
        pending,
        OperateOutcome::Pending {
            request_path: "Device.LocalAgent.Request.1".into()
        }
    );

    stop.store(true, Ordering::Relaxed);
}

#[test]
fn end_to_end_http_auth_csrf_views_explorer_and_sanitization() {
    let mock = seeded_state();
    let (sock, stop) = spawn_mock_broker(Arc::clone(&mock));
    let data_dir = temp_path("data");
    let cfg = Config {
        allow_insecure_http: true,
        usp_socket: Some(sock.to_str().unwrap().into()),
        password_plain: Some("strong-test-pass-123".into()),
        data_dir: data_dir.clone(),
        cache_ttl: Duration::from_secs(0),
        ..Config::default()
    };
    let state = Arc::new(AppState::new(cfg, None).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve(listener, state);
    });

    // Unauthenticated API call returns 401.
    let unauth = http_req(
        addr,
        "GET /api/overview HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(unauth.starts_with("HTTP/1.1 401 "));

    // Login succeeds and issues HttpOnly; SameSite=Strict cookie + CSRF token.
    let login_body = r#"{"username":"admin","password":"strong-test-pass-123"}"#;
    let login_resp = http_req(
        addr,
        &format!(
            "POST /api/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{login_body}",
            login_body.len()
        ),
    );
    assert!(login_resp.starts_with("HTTP/1.1 200 "));
    let (hdrs, body) = split_http(&login_resp);
    assert!(hdrs.contains("HttpOnly; SameSite=Strict"));
    assert!(hdrs.contains("Content-Security-Policy:"));
    let cookie = hdrs
        .lines()
        .find_map(|l| l.strip_prefix("Set-Cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let login_json: serde_json::Value = serde_json::from_str(body).unwrap();
    let csrf = login_json["csrf"].as_str().unwrap().to_string();

    // Mutating request without CSRF is rejected with 403.
    let bad_csrf_body = r#"{"friendly_name":"Blocked"}"#;
    let bad_csrf = http_req(
        addr,
        &format!(
            "POST /api/overview/friendly-name HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nContent-Length: {}\r\n\r\n{bad_csrf_body}",
            bad_csrf_body.len()
        ),
    );
    assert!(bad_csrf.starts_with("HTTP/1.1 403 "));

    // Overview returns live device info, NTP ServerInUse, unsupported LEDs gracefully, and marked app.
    let ov = http_req(
        addr,
        &format!("GET /api/overview HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"),
    );
    let (_, ov_body) = split_http(&ov);
    let ov_json: serde_json::Value = serde_json::from_str(ov_body).unwrap();
    assert_eq!(ov_json["device"]["data"]["model_name"], "LabRouter");
    assert_eq!(ov_json["device"]["data"]["ntp_server"], "pool.ntp.org");
    assert_eq!(ov_json["leds"]["status"], "unsupported");
    assert_eq!(ov_json["apps"]["data"]["units"][0]["marked"], true);

    // Batched Wi-Fi update sends ONE USP Set covering SSID + AccessPoint + Security.
    let wifi_body = r#"{"ssid_path":"Device.WiFi.SSID.1.","ap_path":"Device.WiFi.AccessPoint.1.","ssid":"NewHome","enable":true,"isolation":true,"security_mode":"WPA3-Personal"}"#;
    let wifi_resp = http_req(
        addr,
        &format!(
            "POST /api/wifi/network HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nX-CSRF-Token: {csrf}\r\nContent-Length: {}\r\n\r\n{wifi_body}",
            wifi_body.len()
        ),
    );
    assert!(wifi_resp.starts_with("HTTP/1.1 200 "), "{wifi_resp}");
    assert_eq!(mock.lock().unwrap().last_set_batch_len, 3);

    // Explorer shows dynamic v0.4.0 objects (Device.QoS.) and redacts Password.
    let exp_schema = http_req(
        addr,
        &format!(
            "GET /api/explorer/schema?path=Device. HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"
        ),
    );
    assert!(exp_schema.contains("Device.QoS."));
    let exp_vals = http_req(
        addr,
        &format!(
            "GET /api/explorer/values?path=Device.DeviceInfo. HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"
        ),
    );
    assert!(!exp_vals.contains("top-secret-value"));
    assert!(exp_vals.contains("\"redacted\":true"));

    // Logs strip ANSI escape codes.
    let logs = http_req(
        addr,
        &format!(
            "GET /api/diagnostics/logs HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"
        ),
    );
    assert!(logs.contains("alert line"));
    assert!(!logs.contains("\\u001b"));

    // Metrics and Topology endpoints return structured 200 JSON.
    let metrics_resp = http_req(
        addr,
        &format!("GET /api/metrics HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"),
    );
    assert!(metrics_resp.starts_with("HTTP/1.1 200 "));
    let (_, m_body) = split_http(&metrics_resp);
    let m_json: serde_json::Value = serde_json::from_str(m_body).unwrap();
    assert_eq!(m_json["window_secs"], 900);

    let topo_resp = http_req(
        addr,
        &format!("GET /api/topology HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"),
    );
    assert!(topo_resp.starts_with("HTTP/1.1 200 "));
    let (_, t_body) = split_http(&topo_resp);
    let t_json: serde_json::Value = serde_json::from_str(t_body).unwrap();
    assert_eq!(t_json["gateway"]["model"], "LabRouter");
    // Non-Ethernet Wi-Fi placeholder must be excluded; cpe- prefix stripped from label.
    let eth_ports = t_json["ethernet_ports"].as_array().unwrap();
    assert_eq!(eth_ports.len(), 1);
    assert_eq!(eth_ports[0]["label"], "LAN 1");
    // Remote mesh extender correlates its IP across LAA-bit difference and converts RCPI to dBm.
    let mesh_nodes = t_json["mesh_nodes"].as_array().unwrap();
    assert_eq!(mesh_nodes.len(), 2);
    assert_eq!(mesh_nodes[1]["ip_address"], "192.168.1.120");
    assert_eq!(mesh_nodes[1]["model"], "WHW03v2");
    assert_eq!(mesh_nodes[1]["backhaul_signal_dbm"], "-55");

    // Overview exposes CPU, temperature, and ExecEnv disk space.
    let ov_resp = http_req(
        addr,
        &format!("GET /api/overview HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"),
    );
    let (_, ov_body) = split_http(&ov_resp);
    let ov_json: serde_json::Value = serde_json::from_str(ov_body).unwrap();
    assert_eq!(ov_json["device"]["data"]["cpu_usage_pct"], "14");
    assert_eq!(ov_json["device"]["data"]["temp_c"], "62");
    assert_eq!(
        ov_json["apps"]["data"]["exec_envs"][0]["allocated_disk_kib"],
        "8192"
    );
    assert_eq!(
        ov_json["apps"]["data"]["exec_envs"][0]["available_disk_kib"],
        "4096"
    );

    // Per-client metrics endpoint returns structured JSON.
    let cm_resp = http_req(
        addr,
        &format!(
            "GET /api/metrics/clients HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n\r\n"
        ),
    );
    assert!(cm_resp.starts_with("HTTP/1.1 200 "));
    let (_, cm_body) = split_http(&cm_resp);
    let cm_json: serde_json::Value = serde_json::from_str(cm_body).unwrap();
    assert_eq!(cm_json["window_secs"], 900);

    // Async diagnostic ping matches command_key.
    let ping_body = r#"{"host":"1.1.1.1","count":4}"#;
    let ping_resp = http_req(
        addr,
        &format!(
            "POST /api/diagnostics/ping HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nX-CSRF-Token: {csrf}\r\nContent-Length: {}\r\n\r\n{ping_body}",
            ping_body.len()
        ),
    );
    assert!(ping_resp.starts_with("HTTP/1.1 200 "));
    assert!(ping_resp.contains("\"Success\""));

    // Zero idle writes inside data_dir.
    assert!(!data_dir.join("auth.json").exists());

    // Plain HTML asset serves without gzip header, includes icon rail and cache-busted asset URLs.
    let html = http_req(addr, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(html.contains("<!doctype html>"));
    assert!(html.contains("id=\"icon-rail\""));
    assert!(html.contains("?v="));
    assert!(html.contains("Cache-Control: no-cache"));

    // Static assets support HEAD, no-cache, ETag, and 304 Not Modified on If-None-Match.
    let js_get = http_req(addr, "GET /app.js HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(js_get.starts_with("HTTP/1.1 200 "));
    let (js_hdrs, js_body) = split_http(&js_get);
    assert!(js_hdrs.contains("Cache-Control: no-cache"));
    let etag = js_hdrs
        .lines()
        .find_map(|l| l.strip_prefix("ETag: "))
        .expect("ETag header missing")
        .trim()
        .to_string();
    assert!(!js_body.is_empty());

    let js_head = http_req(addr, "HEAD /app.js HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(js_head.starts_with("HTTP/1.1 200 "));
    let (js_head_hdrs, js_head_body) = split_http(&js_head);
    assert!(js_head_hdrs.contains("Cache-Control: no-cache"));
    assert!(js_head_hdrs.contains(&format!("ETag: {etag}")));
    assert!(js_head_body.is_empty());

    let js_304 = http_req(
        addr,
        &format!("GET /app.js HTTP/1.1\r\nHost: localhost\r\nIf-None-Match: {etag}\r\n\r\n"),
    );
    assert!(js_304.starts_with("HTTP/1.1 304 "), "{js_304}");

    let lic = http_req(addr, "GET /licenses HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(lic.contains("SIL OPEN FONT LICENSE"));

    stop.store(true, Ordering::Relaxed);
    let _ = fs::remove_dir_all(&data_dir);
}

#[derive(Debug)]
struct AcceptAnyCert;
impl ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![rustls::SignatureScheme::ECDSA_NISTP384_SHA384]
    }
}

#[test]
fn tls_self_signed_handshake_and_secure_cookie() {
    let data_dir = temp_path("tls-none");
    let cfg = Config {
        allow_insecure_http: false,
        password_plain: Some("tls-test-pass-123".into()),
        data_dir,
        ..Config::default()
    };
    let tls_cfg = tls::build_server_config(&cfg).unwrap();
    let state = Arc::new(AppState::new(cfg, Some(tls_cfg)).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve(listener, state);
    });

    let _ = RootCertStore::empty();
    let run_login = |kx_groups: Vec<&'static dyn rustls::crypto::SupportedKxGroup>,
                     want_group: rustls::NamedGroup| {
        let mut provider = tls::crypto_provider();
        provider.kx_groups = kx_groups;
        let client_cfg = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCert))
            .with_no_client_auth();
        let sni = ServerName::try_from("localhost").unwrap();
        let conn = ClientConnection::new(Arc::new(client_cfg), sni).unwrap();
        let tcp = TcpStream::connect(addr).unwrap();
        let mut stream = StreamOwned::new(conn, tcp);
        let body = r#"{"username":"admin","password":"tls-test-pass-123"}"#;
        let req = format!(
            "POST /api/auth/login HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("HTTP/1.1 200 "), "{want_group:?}: {text}");
        assert!(text.contains("; Secure"));
        assert!(text.contains("Strict-Transport-Security:"));
        assert_eq!(
            stream.conn.negotiated_key_exchange_group().unwrap().name(),
            want_group
        );
        assert_eq!(
            stream.conn.negotiated_cipher_suite().unwrap().suite(),
            rustls::CipherSuite::TLS13_AES_256_GCM_SHA384
        );
    };

    // Default preference negotiates hybrid X25519MLKEM768 + TLS13_AES_256_GCM_SHA384.
    run_login(
        tls::crypto_provider().kx_groups,
        rustls::NamedGroup::X25519MLKEM768,
    );
    // CNSA 2.0 hybrid P-384 + ML-KEM-1024 round-trip.
    run_login(
        vec![&tls::Secp384r1MlKem1024Kx],
        rustls::NamedGroup::secp384r1MLKEM1024,
    );
    // Interim classical P-384 fallback.
    run_login(vec![&tls::Secp384r1Kx], rustls::NamedGroup::secp384r1);
}

#[test]
fn metrics_sampler_bypasses_read_cache() {
    let mut vals = BTreeMap::new();
    vals.insert("Device.Ethernet.Interface.1.Name".into(), "eth0".into());
    vals.insert("Device.Ethernet.Interface.1.Alias".into(), "wan".into());
    vals.insert("Device.Ethernet.Interface.1.Status".into(), "Up".into());
    vals.insert(
        "Device.Ethernet.Interface.1.Stats.BytesReceived".into(),
        "1000000".into(),
    );
    vals.insert(
        "Device.Ethernet.Interface.1.Stats.BytesSent".into(),
        "500000".into(),
    );
    vals.insert(
        "Device.Ethernet.Interface.1.Stats.ErrorsReceived".into(),
        "0".into(),
    );
    vals.insert(
        "Device.Ethernet.Interface.1.Stats.ErrorsSent".into(),
        "0".into(),
    );
    let mock = Arc::new(Mutex::new(MockState {
        values: vals,
        ..Default::default()
    }));
    let (sock, stop) = spawn_mock_broker(Arc::clone(&mock));

    // Long 60s cache TTL must not cause alternating zero deltas during 2s metric sampling.
    let bridge = UspBridge::new(
        Some(sock.to_str().unwrap().into()),
        "os::ui-metrics-test".into(),
        Duration::from_secs(60),
        Duration::from_secs(2),
    );
    let collector = MetricsCollector::new(Duration::from_secs(2));

    collector.sample_once(&bridge);
    for step in 1..=2u64 {
        {
            let mut st = mock.lock().unwrap();
            st.values.insert(
                "Device.Ethernet.Interface.1.Stats.BytesReceived".into(),
                (1_000_000 + step * 250_000).to_string(),
            );
            st.values.insert(
                "Device.Ethernet.Interface.1.Stats.BytesSent".into(),
                (500_000 + step * 125_000).to_string(),
            );
        }
        thread::sleep(Duration::from_millis(150));
        collector.sample_once(&bridge);
    }

    let snap = collector.snapshot();
    assert_eq!(snap["sample_count"], 2);
    let pts = snap["interfaces"][0]["points"].as_array().unwrap();
    assert_eq!(pts.len(), 2);
    for pt in pts {
        assert!(
            pt["rx_bps"].as_u64().unwrap() > 0,
            "unexpected zero rx_bps: {pt}"
        );
        assert!(
            pt["tx_bps"].as_u64().unwrap() > 0,
            "unexpected zero tx_bps: {pt}"
        );
    }

    stop.store(true, Ordering::Relaxed);
}
