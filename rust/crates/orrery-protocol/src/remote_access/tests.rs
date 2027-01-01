//! packages/protocol/test/remote-access.test.ts, but for what only the desktop app uses.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{OrreryError, spawn};
use orrery_js::json::stringify;
use orrery_testkit::{TempWorkspace, local, local_paused, settle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::sleep;

use super::fake_ssh::*;
use super::*;

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

/// Read a connection to what ends it.
async fn read_end(connection: &mut Box<dyn Connection>) -> std::io::Result<String> {
    let mut text = String::new();
    connection.read_to_string(&mut text).await?;
    Ok(text)
}

mod one_tunnel {
    use super::*;

    #[test]
    fn opens_once_a_probe_stream_authenticates() {
        local_paused(async {
            let bed = Bed::new(|_| {}, authenticates);
            assert_eq!(bed.tunnel.state(), TunnelState::Starting);
            bed.open().await;
            assert_eq!(bed.tunnel.state(), TunnelState::Open);
            // The probe carried nothing: its stdin was closed at once.
            assert_eq!(bed.started(), 1);
            assert_eq!(bed.ssh(0).received.text(), "");
            assert!(bed.ssh(0).received.is_ended());
            // It is ended when the daemon does not end it.
            assert!(!bed.ssh(0).killed.get());
            sleep(Duration::from_secs(11)).await;
            assert!(bed.ssh(0).killed.get());
            assert_eq!(bed.tunnel.open().await.unwrap_err().message(), "Tunnel already open");
            bed.tunnel.close().await;
            assert_eq!(bed.tunnel.state(), TunnelState::Closed);
        });
    }

    #[test]
    fn refuses_without_retrying() {
        for (line, code) in [
            ("Host key verification failed.", TunnelRefusalCode::HostKeyChanged),
            ("root@h: Permission denied (publickey).", TunnelRefusalCode::AuthFailed),
            (
                "ssh: connect to host lab port 22: Connection refused",
                TunnelRefusalCode::Unreachable,
            ),
        ] {
            local_paused(async {
                let bed = Bed::new(
                    |_| {},
                    move |ssh, _| {
                        ssh.say(line);
                        ssh.exit(255);
                    },
                );
                assert_eq!(bed.refused().await, code);
                sleep(Duration::from_secs(60)).await;
                assert_eq!(bed.started(), 1);
                assert_eq!(bed.tunnel.state(), TunnelState::Failed { refusal: code });
            });
        }
    }

    #[test]
    fn reports_a_missing_ssh_and_one_that_never_authenticates() {
        local_paused(async {
            let missing = Bed::new(|options| options.spawn = Rc::new(no_ssh), |_, _| {});
            assert_eq!(missing.refused().await, TunnelRefusalCode::SshMissing);

            let silent = Bed::new(|_| {}, |_, _| {});
            assert_eq!(silent.refused().await, TunnelRefusalCode::Timeout);
            assert!(silent.ssh(0).killed.get());
        });
    }

    #[test]
    fn binds_each_connection_to_its_own_authenticated_ssh_and_nothing_else_ever_sees_its_bytes() {
        local_paused(async {
            let bed = Bed::new(|_| {}, authenticates);
            bed.open().await;
            let mut a = bed.tunnel.connect().unwrap();
            let mut b = bed.tunnel.connect().unwrap();
            assert_eq!(bed.started(), 3);
            assert!((0..3).all(|n| bed.ssh(n).has("-W")));
            a.write_all(b"Authorization: Bearer A\r\n").await.unwrap();
            b.write_all(b"Authorization: Bearer B\r\n").await.unwrap();
            let received: Vec<String> = (0..3).map(|n| bed.ssh(n).received.text()).collect();
            assert_eq!(
                received,
                ["", "Authorization: Bearer A\r\n", "Authorization: Bearer B\r\n"]
            );
            // What the daemon sends back over a stream comes out of that connection only.
            bed.ssh(1).stdout.send(b"HTTP/1.1 200 OK\r\n");
            let mut read = [0; 64];
            let n = a.read(&mut read).await.unwrap();
            assert_eq!(&read[..n], b"HTTP/1.1 200 OK\r\n");
            drop(a);
            assert!(bed.ssh(1).killed.get());
            assert!(!bed.ssh(2).killed.get());
            bed.tunnel.close().await;
            assert!(b.read(&mut read).await.is_err());
            assert!(bed.ssh(2).killed.get());
        });
    }

    #[test]
    fn ends_a_connection_with_its_ssh_and_nothing_is_redialled() {
        local_paused(async {
            let bed = Bed::new(|_| {}, authenticates);
            bed.open().await;
            let mut connection = bed.tunnel.connect().unwrap();
            connection.write_all(b"first\n").await.unwrap();
            settle().await;
            bed.ssh(1).stdout.send(b"last");
            bed.ssh(1).exit(255);
            // The reader still gets the last bytes; then it is over, and that is no refusal.
            assert_eq!(read_end(&mut connection).await.unwrap(), "last");
            assert!(connection.write_all(b"after loss\n").await.is_err());
            sleep(Duration::from_secs(60)).await;
            assert_eq!(bed.started(), 2);
            assert_eq!(bed.ssh(1).received.text(), "first\n");
            assert_eq!(bed.tunnel.state(), TunnelState::Open);
            bed.tunnel.close().await;
        });
    }

    #[test]
    fn an_end_of_input_reaches_the_daemon_and_the_answer_still_comes_back() {
        local_paused(async {
            let bed = Bed::new(|_| {}, authenticates);
            bed.open().await;
            let mut connection = bed.tunnel.connect().unwrap();
            connection.write_all(b"ask").await.unwrap();
            connection.shutdown().await.unwrap();
            assert!(bed.ssh(1).received.is_ended());
            assert!(connection.write_all(b"more").await.is_err());
            bed.ssh(1).stdout.send(b"answer");
            bed.ssh(1).exit(0);
            assert_eq!(read_end(&mut connection).await.unwrap(), "answer");
        });
    }

    #[test]
    fn a_connection_whose_ssh_is_refused_fails_with_that_refusal_whichever_way_it_is_used() {
        local_paused(async {
            let bed = Bed::new(
                |_| {},
                |ssh, n| {
                    if n == 1 {
                        return ssh.say(AUTHED);
                    }
                    ssh.say("ssh: connect to host lab port 22: Connection refused");
                    ssh.exit(255);
                },
            );
            bed.open().await;
            let mut reading = bed.tunnel.connect().unwrap();
            let error = read_end(&mut reading).await.unwrap_err();
            assert_eq!(io_refusal(&error), Some(TunnelRefusalCode::Unreachable));
            let mut writing = bed.tunnel.connect().unwrap();
            // The bytes wait in the ssh that has not connected yet, and go nowhere.
            let error = loop {
                if let Err(error) = writing.write_all(b"secret").await {
                    break error;
                }
                settle().await;
            };
            assert_eq!(io_refusal(&error), Some(TunnelRefusalCode::Unreachable));
        });
    }

    #[test]
    fn refuses_connections_after_close_and_closing_ends_every_open_one() {
        local_paused(async {
            let bed = Bed::new(|_| {}, authenticates);
            assert_eq!(refusal(bed.tunnel.connect().map(drop)), TunnelRefusalCode::Closed);
            bed.open().await;
            let mut connection = bed.tunnel.connect().unwrap();
            bed.tunnel.close().await;
            assert!(read_end(&mut connection).await.is_err());
            assert!(bed.ssh(1).killed.get());
            assert_eq!(refusal(bed.tunnel.connect().map(drop)), TunnelRefusalCode::Closed);
            assert_eq!(bed.started(), 2);

            // Single-use once closed, opened before or not.
            assert_eq!(bed.refused().await, TunnelRefusalCode::Closed);
            let unused = Bed::new(|_| {}, authenticates);
            unused.tunnel.close().await;
            assert_eq!(unused.refused().await, TunnelRefusalCode::Closed);
        });
    }

    #[test]
    fn shows_a_stream_that_cannot_authenticate_recovers_on_the_next_and_stops_for_a_changed_key() {
        local_paused(async {
            let next: Rc<Cell<&str>> = Rc::new(Cell::new(AUTHED));
            let said = next.clone();
            let bed = Bed::new(
                |_| {},
                move |ssh, _| {
                    ssh.say(said.get());
                    if said.get() != AUTHED {
                        ssh.exit(255);
                    }
                },
            );
            bed.open().await;
            let mut kept = bed.tunnel.connect().unwrap();
            settle().await;
            next.set("ssh: connect to host lab port 22: Connection timed out");
            let _lost = bed.tunnel.connect().unwrap();
            settle().await;
            let lost = TunnelState::Reconnecting {
                attempt: 1,
                refusal: TunnelRefusalCode::Unreachable,
            };
            assert_eq!(bed.tunnel.state(), lost);
            next.set(AUTHED);
            let _next = bed.tunnel.connect().unwrap();
            settle().await;
            assert_eq!(bed.tunnel.state(), TunnelState::Open);
            next.set("Host key verification failed.");
            let _changed = bed.tunnel.connect().unwrap();
            settle().await;
            let changed = TunnelRefusalCode::HostKeyChanged;
            assert_eq!(bed.tunnel.state(), TunnelState::Failed { refusal: changed });
            // Everything still open ends, and nothing new starts.
            assert!(read_end(&mut kept).await.is_err());
            let started = bed.started();
            assert_eq!(refusal(bed.tunnel.connect().map(drop)), changed);
            assert_eq!(bed.started(), started);
            bed.tunnel.close().await;
        });
    }

    #[test]
    fn a_daemon_port_that_refuses_the_channel_is_not_a_tunnel_failure() {
        local_paused(async {
            let bed = Bed::new(
                |_| {},
                |ssh, _| {
                    ssh.say(AUTHED);
                    ssh.say("channel 0: open failed: connect failed: Connection refused");
                    ssh.say("stdio forwarding failed");
                    ssh.exit(255);
                },
            );
            bed.open().await;
            let mut connection = bed.tunnel.connect().unwrap();
            assert_eq!(read_end(&mut connection).await.unwrap(), "");
            assert_eq!(bed.tunnel.state(), TunnelState::Open);
        });
    }
}

mod pins {
    use super::*;

    #[test]
    fn enrolls_a_pin_once_then_fails_closed_when_it_goes_missing_empty_or_unreadable() {
        local_paused(async {
            let dir = TempWorkspace::new();
            let file = dir.join("lab.known_hosts");
            let writes = file.clone();
            let bed = Bed::in_dir(
                dir,
                |_| {},
                move |ssh, n| {
                    if n == 1 {
                        assert!(ssh.has("StrictHostKeyChecking=accept-new"));
                        // ssh's accept-new writes the key; the tunnel records the enrollment once
                        // authenticated.
                        std::fs::write(&writes, PIN).unwrap();
                    } else {
                        assert!(ssh.has("StrictHostKeyChecking=yes"));
                    }
                    ssh.say(AUTHED);
                },
            );
            let pins = bed.pins.as_str();
            assert_eq!(pin_state(pins), PinState::None);
            assert_eq!(bed.tunnel.pinned_keys(), None);
            bed.open().await;
            assert_eq!(pin_state(pins), PinState::Pinned);
            let marker = bed.dir.join("lab.known_hosts.enrolled");
            assert!(marker.exists());

            // Deleted after enrollment: the open tunnel still checks every stream against the pin it
            // sealed, never accepting a new key, and a new tunnel starts no ssh at all.
            std::fs::remove_file(&file).unwrap();
            assert_eq!(pin_state(pins), PinState::Broken);
            let _connection = bed.tunnel.connect().unwrap();
            settle().await;
            assert_eq!(bed.started(), 2);
            assert_eq!(bed.tunnel.pinned_keys().as_deref(), Some(PIN_KEYS));
            let fresh = |change: fn(&mut SshTunnelOptions)| {
                let pins = pins.to_owned();
                Bed::new(
                    move |options| {
                        options.known_hosts_file = pins;
                        change(options);
                    },
                    authenticates,
                )
            };
            let again = fresh(|_| {});
            assert_eq!(again.refused().await, TunnelRefusalCode::HostKeyMissing);
            assert_eq!(again.started(), 0);
            bed.tunnel.close().await;

            // Emptied, without a key, or a directory where the file was: broken with or without the
            // marker, for there is nothing to trust.
            let damage: [fn(&std::path::Path); 3] = [
                |file| std::fs::write(file, "").unwrap(),
                |file| std::fs::write(file, "# nothing here\n").unwrap(),
                |file| std::fs::create_dir(file).unwrap(),
            ];
            for enrolled in [true, false] {
                if !enrolled {
                    std::fs::remove_file(&marker).unwrap();
                }
                for damage in damage {
                    damage(&file);
                    assert_eq!(pin_state(pins), PinState::Broken);
                    let again = fresh(|_| {});
                    assert_eq!(again.refused().await, TunnelRefusalCode::HostKeyMissing);
                    assert_eq!(again.started(), 0);
                    let _ = std::fs::remove_dir(&file).or_else(|_| std::fs::remove_file(&file));
                }
            }
            // Only without the marker does a missing file enroll again.
            assert_eq!(pin_state(pins), PinState::None);
        });
    }

    #[test]
    fn refuses_a_stream_whose_pin_enrollment_cannot_be_written() {
        local_paused(async {
            let broken = |_: &str| Err(OrreryError::plain("EROFS: read-only file system"));
            let refused = TunnelRefusalCode::PinWriteFailed;
            // At open: the probe is never reported ready, and nothing is left running.
            let first = Bed::new(|options| options.mark_enrolled = Some(Rc::new(broken)), authenticates);
            assert_eq!(first.refused().await, refused);
            assert_eq!(first.tunnel.state(), TunnelState::Failed { refusal: refused });
            assert!(first.ssh(0).killed.get());

            // After open: that connection is closed with the refusal, and the tunnel stops.
            let fail = Rc::new(Cell::new(false));
            let failing = fail.clone();
            let mark = move |file: &str| if failing.get() { broken(file) } else { Ok(()) };
            let later = Bed::new(|options| options.mark_enrolled = Some(Rc::new(mark)), authenticates);
            later.open().await;
            fail.set(true);
            let mut connection = later.tunnel.connect().unwrap();
            let error = read_end(&mut connection).await.unwrap_err();
            assert_eq!(io_refusal(&error), Some(refused));
            assert!(later.ssh(1).killed.get());
            assert_eq!(later.tunnel.state(), TunnelState::Failed { refusal: refused });
            assert_eq!(refusal(later.tunnel.connect().map(drop)), refused);

            // Behind a jump host, the jump's own enrollment failing refuses the open too.
            let jump = Bed::new(
                |options| {
                    options.profile = jumping();
                    options.mark_enrolled = Some(Rc::new(broken));
                },
                authenticates,
            );
            assert_eq!(jump.refused().await, refused);
            assert_eq!(jump.started(), 1);
            assert!(jump.ssh(0).killed.get());
        });
    }

    #[test]
    fn seals_its_pins_streams_and_commands_check_the_tunnels_own_copy_and_only_the_keys_expected() {
        local_paused(async {
            let expect = |options: &mut SshTunnelOptions| options.expect_keys = Some(PIN_KEYS.to_owned());
            let bed = Bed::pinned(expect, |ssh, _| {
                // Never the live pin file: the tunnel's sealed copy, strictly.
                assert!(ssh.has("StrictHostKeyChecking=yes"));
                let own = |arg: &String| arg.starts_with("UserKnownHostsFile=") && arg.contains(".session-");
                assert!(ssh.args.iter().any(own));
                ssh.say(AUTHED);
                if !ssh.has("-W") {
                    ssh.exit(0);
                }
            });
            assert_eq!(tunnel_key_identity(&bed.pins, false), PIN_KEYS);
            bed.open().await;
            assert_eq!(bed.tunnel.pinned_keys().as_deref(), Some(PIN_KEYS));
            // The live pin now vouches for another key: what the tunnel carries does not change.
            let other = "orca-lab ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5\n"; // rename-keep: the ssh alias existing pins use
            bed.dir.write("lab.known_hosts", other);
            let _connection = bed.tunnel.connect().unwrap();
            let list = words(&["orrery", "auth", "list"]);
            assert_eq!(bed.tunnel.exec(&list, 1_000).await.unwrap().code, 0);
            assert_eq!(bed.tunnel.pinned_keys().as_deref(), Some(PIN_KEYS));
            let sessions = |bed: &Bed| {
                let names = std::fs::read_dir(bed.dir.path()).unwrap();
                names
                    .filter(|entry| {
                        entry
                            .as_ref()
                            .unwrap()
                            .file_name()
                            .to_str()
                            .unwrap()
                            .contains(".session-")
                    })
                    .count()
            };
            assert_eq!(sessions(&bed), 1);
            bed.tunnel.close().await;
            assert_eq!(sessions(&bed), 0);

            // A tunnel expecting other keys refuses before any ssh starts.
            let dir = TempWorkspace::new();
            dir.write("lab.known_hosts", other);
            let changed = Bed::in_dir(dir, expect, authenticates);
            assert_eq!(changed.refused().await, TunnelRefusalCode::HostKeyChanged);
            assert_eq!((changed.started(), sessions(&changed)), (0, 0));
            // And one that expects keys where none are pinned.
            let none = Bed::new(expect, authenticates);
            assert_eq!(none.refused().await, TunnelRefusalCode::HostKeyMissing);
            assert_eq!(none.started(), 0);
        });
    }

    #[test]
    fn names_the_keys_the_pins_vouch_for_so_a_reset_pin_reads_as_another_server() {
        let dir = TempWorkspace::new();
        let pins = dir.join("lab.known_hosts").to_str().unwrap().to_owned();
        assert_eq!(tunnel_key_identity(&pins, true), "[null,null]");
        dir.write(
            "lab.known_hosts",
            "# x\nb ssh-rsa BBBB comment\n\na ssh-ed25519 AAAA\nc ssh-rsa BBBB\n",
        );
        dir.write("lab.known_hosts.jump", PIN);
        assert_eq!(
            tunnel_key_identity(&pins, true),
            r#"["ssh-ed25519 AAAA\nssh-rsa BBBB","ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6"]"#
        );
        assert_eq!(
            tunnel_key_identity(&pins, false),
            r#"["ssh-ed25519 AAAA\nssh-rsa BBBB",null]"#
        );
    }

    #[test]
    fn a_pinned_only_tunnel_never_trusts_a_key_on_first_use() {
        local_paused(async {
            let only = |options: &mut SshTunnelOptions| options.pinned_only = true;
            let through_jump = |options: &mut SshTunnelOptions| {
                options.pinned_only = true;
                options.profile = jumping();
            };
            // Nothing pinned, a jump host that is not, and a server that is not behind one that is.
            let jump_only = TempWorkspace::new();
            jump_only.write("lab.known_hosts.jump", PIN);
            for bed in [
                Bed::new(only, authenticates),
                Bed::pinned(through_jump, authenticates),
                Bed::in_dir(jump_only, through_jump, authenticates),
            ] {
                assert_eq!(bed.refused().await, TunnelRefusalCode::HostKeyMissing);
                assert_eq!(bed.started(), 0);
                let refusal = TunnelRefusalCode::HostKeyMissing;
                assert_eq!(bed.tunnel.state(), TunnelState::Failed { refusal });
            }
            let pinned = Bed::pinned(only, authenticates);
            pinned.open().await;
            assert!(pinned.ssh(0).has("StrictHostKeyChecking=yes"));
            assert!(pinned.tunnel.pinned_keys().is_some());
        });
    }
}

mod jump {
    use super::*;

    #[test]
    fn starts_a_jump_host_first_ends_every_stream_when_it_drops_and_restarts_it() {
        local_paused(async {
            let bed = Bed::new(|options| options.profile = jumping(), authenticates);
            bed.open().await;
            assert_eq!(bed.started(), 2);
            assert!(bed.ssh(0).has("-L") && bed.ssh(1).has("-W"));
            // The jump host's ssh only forwards: it reads nothing. The server hop carries a stream.
            assert_eq!(bed.ssh(0).stdin_mode, SshStdin::Ignore);
            assert_eq!(bed.ssh(1).stdin_mode, SshStdin::Pipe);
            let mut connection = bed.tunnel.connect().unwrap();
            bed.ssh(0).exit(255);
            // The loss counts at once, before anything else has run.
            assert_eq!(refusal(bed.tunnel.connect().map(drop)), TunnelRefusalCode::Unreachable);
            assert!(read_end(&mut connection).await.is_err());
            assert!(bed.ssh(2).killed.get());
            settle().await;
            let lost = TunnelState::Reconnecting {
                attempt: 1,
                refusal: TunnelRefusalCode::SshFailed,
            };
            assert_eq!(bed.tunnel.state(), lost);
            sleep(Duration::from_millis(6)).await;
            settle().await;
            assert_eq!((bed.started(), bed.tunnel.state()), (4, TunnelState::Open));
            let _next = bed.tunnel.connect().unwrap();
            bed.tunnel.close().await;
            assert!((0..bed.started()).all(|n| bed.ssh(n).killed.get() || n == 0));
        });
    }

    #[test]
    fn waits_longer_between_restarts_and_stops_for_what_only_the_person_can_fix() {
        local_paused(async {
            let bed = Bed::new(
                |options| options.profile = jumping(),
                |ssh, n| match n {
                    1 | 2 => authenticates(ssh, n),
                    6 => {
                        ssh.say("j@bastion: Permission denied (publickey).");
                        ssh.exit(255);
                    }
                    _ => ssh.exit(255),
                },
            );
            bed.open().await;
            bed.ssh(0).exit(255);
            for (after, started) in [(5, 3), (10, 4), (20, 5), (20, 6)] {
                sleep(Duration::from_millis(after - 1)).await;
                assert_eq!(bed.started(), started - 1);
                sleep(Duration::from_millis(1)).await;
                settle().await;
                assert_eq!(bed.started(), started);
            }
            let refusal = TunnelRefusalCode::AuthFailed;
            assert_eq!(bed.tunnel.state(), TunnelState::Failed { refusal });
            sleep(Duration::from_secs(60)).await;
            assert_eq!(bed.started(), 6);
        });
    }

    #[test]
    fn closing_stops_a_restart_that_is_waiting() {
        local_paused(async {
            let bed = Bed::new(|options| options.profile = jumping(), authenticates);
            bed.open().await;
            bed.ssh(0).exit(255);
            settle().await;
            bed.tunnel.close().await;
            sleep(Duration::from_secs(60)).await;
            assert_eq!((bed.started(), bed.tunnel.state()), (2, TunnelState::Closed));
        });
    }

    #[test]
    fn leaves_nothing_running_when_the_server_hop_fails_behind_a_working_jump_host() {
        local_paused(async {
            let bed = Bed::new(
                |options| options.profile = jumping(),
                |ssh, n| {
                    if n == 1 {
                        return ssh.say(LISTENING);
                    }
                    ssh.say("Host key verification failed.");
                    ssh.exit(255);
                },
            );
            assert_eq!(bed.refused().await, TunnelRefusalCode::HostKeyChanged);
            assert!(bed.ssh(0).killed.get());
        });
    }
}

mod commands {
    use super::*;

    fn list() -> Vec<String> {
        words(&["orrery", "auth", "list", "--json"])
    }

    /// An open tunnel whose second ssh, the command's, `script` plays.
    async fn running(script: impl Fn(&FakeSsh) + 'static) -> Bed {
        let play = move |ssh: &FakeSsh, n| if n == 1 { ssh.say(AUTHED) } else { script(ssh) };
        let bed = Bed::pinned(|_| {}, play);
        bed.open().await;
        bed
    }

    #[test]
    fn runs_a_command_instead_of_forwarding_with_the_same_pinned_config_free_ssh() {
        let dir = TempWorkspace::new();
        let hops = tunnel_hops(&profile(), dir.join("lab.known_hosts").to_str().unwrap(), 0);
        let command = words(&["C:/Orrery/orrery.cmd", "auth", "revoke", "AbC_dEf-1234"]);
        let args = command_args(&hops.daemon, &command).unwrap();
        let stream = hop_args(&hops.daemon).unwrap();
        let carries = stream.iter().position(|arg| arg == "-W").unwrap();
        assert_eq!(stream[carries + 1], "127.0.0.1:6722");
        let mut expected = stream;
        expected.drain(carries..carries + 2);
        expected.extend(command);
        assert_eq!(args, expected);
    }

    #[test]
    fn refuses_words_a_shell_could_read_before_ssh_starts() {
        local_paused(async {
            let bed = running(|_| {}).await;
            let refused: [&[&str]; 11] = [
                &[],
                &["orrery", "a b"],
                &["orrery;id"],
                &["$(id)"],
                &["orrery", "'x'"],
                &["orrery", "a&b"],
                &["orrery", "%PATH%"],
                // A backslash escapes in sh and is literal in cmd: the same word, two meanings.
                &["C:\\Orrery\\orrery.cmd"],
                &["orrery", "a\\nb"],
                &["orrery", ""],
                &["dd", "of=/tmp/x"],
            ];
            for command in refused {
                let error = bed.tunnel.exec(&words(command), 1_000).await.unwrap_err();
                assert!(error.downcast_ref::<RemoteCommandRefused>().is_some(), "{command:?}");
            }
            assert_eq!(bed.started(), 1);
        });
    }

    #[test]
    fn collects_the_commands_output_and_its_own_error_lines_over_a_strictly_pinned_ssh() {
        local_paused(async {
            let bed = running(|ssh| {
                assert!(ssh.has("StrictHostKeyChecking=yes") && !ssh.has("StrictHostKeyChecking=accept-new"));
                assert_eq!(ssh.args.last().unwrap(), "--json");
                // On a real pipe that Orrery closes, never on "nothing" (#881).
                assert_eq!(ssh.stdin_mode, SshStdin::Pipe);
                assert!(ssh.received.is_ended());
                ssh.say(AUTHED);
                ssh.say("debug1: client_input_channel_req: channel 0 rtype exit-status reply 0");
                ssh.say("warning: something from orrery");
                ssh.stdout.send(b"{\"ok\":");
                ssh.stdout.send(b"true}");
                ssh.exit(3);
            })
            .await;
            let expected = RemoteResult {
                code: 3,
                stdout: r#"{"ok":true}"#.to_owned(),
                server_lines: words(&["warning: something from orrery"]),
                ran_as: None,
            };
            assert_eq!(bed.tunnel.exec(&list(), 60_000).await.unwrap(), expected);
        });
    }

    #[test]
    fn reads_a_result_only_once_the_output_has_drained_and_output_that_never_ends_is_a_failure() {
        local_paused(async {
            let late = running(|ssh| {
                ssh.say(AUTHED);
                ssh.stdout.send(b"{");
                ssh.exit_talking(0);
                let ssh = ssh.clone();
                spawn(async move {
                    sleep(Duration::from_millis(1_500)).await;
                    ssh.stdout.send(b"}");
                    ssh.exit(0);
                });
            })
            .await;
            assert_eq!(late.tunnel.exec(&list(), 1_000).await.unwrap().stdout, "{}");
            let endless = running(|ssh| {
                ssh.say(AUTHED);
                ssh.exit_talking(0);
            })
            .await;
            let refused = refusal(endless.tunnel.exec(&list(), 60_000).await);
            assert_eq!(refused, TunnelRefusalCode::SshFailed);
        });
    }

    #[test]
    fn refuses_like_a_stream_when_ssh_fails_times_out_or_prints_too_much() {
        local_paused(async {
            let denied = running(|ssh| {
                ssh.say("casey@lab: Permission denied (publickey).");
                ssh.exit(255);
            })
            .await;
            let refused = refusal(denied.tunnel.exec(&list(), 60_000).await);
            assert_eq!(refused, TunnelRefusalCode::AuthFailed);

            let stuck = running(|ssh| ssh.say(AUTHED)).await;
            let refused = refusal(stuck.tunnel.exec(&list(), 30).await);
            assert_eq!(refused, TunnelRefusalCode::Timeout);
            assert!(stuck.ssh(1).killed.get());

            let loud = running(|ssh| {
                ssh.say(AUTHED);
                ssh.stdout.send(&[b'x'; 70 * 1024]);
                ssh.exit(0);
            })
            .await;
            let refused = refusal(loud.tunnel.exec(&list(), 60_000).await);
            assert_eq!(refused, TunnelRefusalCode::SshFailed);
        });
    }

    #[test]
    fn runs_only_on_an_open_tunnel_that_sealed_its_pins() {
        local_paused(async {
            // Open, but ssh recorded no key.
            let unsealed = Bed::new(|_| {}, authenticates);
            let closed = refusal(unsealed.tunnel.exec(&list(), 1_000).await);
            assert_eq!(closed, TunnelRefusalCode::Closed);
            unsealed.open().await;
            assert_eq!(unsealed.tunnel.pinned_keys(), None);
            let refused = refusal(unsealed.tunnel.exec(&list(), 1_000).await);
            assert_eq!(refused, TunnelRefusalCode::HostKeyMissing);
            assert_eq!(unsealed.started(), 1);
        });
    }

    #[test]
    fn closing_the_tunnel_stops_a_running_command() {
        local_paused(async {
            let bed = running(|ssh| {
                ssh.say(AUTHED);
                ssh.stdout.send(b"partial");
            })
            .await;
            let tunnel = bed.tunnel.clone();
            let running = spawn(async move { tunnel.exec(&list(), 60_000).await });
            settle().await;
            assert_eq!(bed.started(), 2);
            bed.tunnel.close().await;
            assert!(bed.ssh(1).killed.get());
            assert_eq!(running.await.unwrap().unwrap().code, 255);
            let refused = refusal(bed.tunnel.exec(&list(), 1_000).await);
            assert_eq!(refused, TunnelRefusalCode::Closed);
        });
    }
}

mod server_cli_across_the_rename {
    use super::*;
    use crate::remote_access::server_command::run_as_either;

    /// Runs `command` where only the CLIs `has` exist, and says what was run.
    async fn run(has: &[&str], command: &[&str]) -> (RemoteResult, Vec<Vec<String>>) {
        let (command, calls) = (words(command), RefCell::new(Vec::new()));
        let result = run_as_either("new-cli", "old-cli", &command, async |command| {
            let name = command[0].clone();
            calls.borrow_mut().push(command);
            let found = has.contains(&name.as_str());
            Ok(RemoteResult {
                code: if found { 0 } else { 127 },
                server_lines: if found {
                    Vec::new()
                } else {
                    vec![format!("sh: {name}: not found")]
                },
                ..RemoteResult::default()
            })
        });
        (result.await.unwrap(), calls.into_inner())
    }

    #[test]
    fn runs_the_default_cli_and_on_a_server_that_has_only_the_old_name_that_one() {
        local(async {
            let (result, calls) = run(&["new-cli", "old-cli"], &["new-cli", "auth", "list"]).await;
            assert_eq!((result.code, result.ran_as), (0, None));
            assert_eq!(calls, [words(&["new-cli", "auth", "list"])]);
            // Which CLI ran is told, so what it issued is revoked through that one.
            let (result, calls) = run(&["old-cli"], &["new-cli", "auth", "list"]).await;
            assert_eq!((result.code, result.ran_as.as_deref()), (0, Some("old-cli")));
            let both = [words(&["new-cli", "auth", "list"]), words(&["old-cli", "auth", "list"])];
            assert_eq!(calls, both);
        });
    }

    #[test]
    fn never_retries_a_command_the_profile_names_or_one_that_ran() {
        local(async {
            let (result, calls) = run(&[], &["/srv/x/cli", "auth", "list"]).await;
            assert_eq!((result.code, calls.len()), (127, 1));
            let (command, calls) = (words(&["new-cli"]), Cell::new(0));
            let failing = run_as_either("new-cli", "old-cli", &command, async |_| {
                calls.set(calls.get() + 1);
                Ok(RemoteResult {
                    code: 1,
                    ..RemoteResult::default()
                })
            });
            assert_eq!((failing.await.unwrap().code, calls.get()), (1, 1));
        });
        let windows = RemoteResult {
            code: 1,
            server_lines: words(&["'orrery' is not recognized as an internal command"]),
            ..RemoteResult::default()
        };
        assert!(command_not_found(&windows));
    }
}

mod tailnet_profiles {
    use super::*;

    fn bound(resolve: Option<Result<&'static str, TunnelRefusalCode>>) -> Bed {
        Bed::new(
            |options| {
                options.profile.destination = "casey@build-1.example-tailnet.ts.net".to_owned();
                options.profile.tailnet = Some(TailnetBinding {
                    node: "nBuild1".to_owned(),
                    name: "build-1.example-tailnet.ts.net".to_owned(),
                });
                options.resolve_host = resolve.map(|answer| -> ResolveHost {
                    Rc::new(move || Box::pin(async move { answer.map(str::to_owned).map_err(TunnelRefusal) }))
                });
            },
            authenticates,
        )
    }

    #[test]
    fn dials_the_nodes_current_address_under_the_profiles_own_alias() {
        local_paused(async {
            let bed = bound(Some(Ok("100.101.102.103")));
            bed.open().await;
            assert_eq!(bed.ssh(0).args.last().unwrap(), "casey@100.101.102.103");
            assert!(bed.ssh(0).has("HostKeyAlias=orca-lab")); // rename-keep: the ssh alias existing pins use
        });
    }

    #[test]
    fn refuses_without_a_resolver_or_when_the_node_moved_before_ssh_starts() {
        local_paused(async {
            for (resolve, code) in [
                (None, TunnelRefusalCode::TailnetUnavailable),
                (
                    Some(Err(TunnelRefusalCode::TailnetMoved)),
                    TunnelRefusalCode::TailnetMoved,
                ),
                (
                    Some(Ok("100.64.0.1 -oProxyCommand=x")),
                    TunnelRefusalCode::TailnetUnavailable,
                ),
            ] {
                let bed = bound(resolve);
                assert_eq!(bed.refused().await, code);
                assert_eq!(bed.started(), 0);
            }
        });
    }

    #[test]
    fn refuses_a_login_that_waits_for_approval_at_once_and_takes_no_other_origins_word_for_one() {
        local_paused(async {
            let ask = |url: &'static str, change: fn(&mut SshTunnelOptions)| {
                Bed::new(change, move |ssh, _| {
                    ssh.say("# Tailscale SSH requires an additional check.");
                    ssh.say(&format!("# To authenticate, visit: {url}"));
                })
            };
            let waiting = ask("https://login.tailscale.com/a/l1a2b3c4", |options| {
                options.ready_timeout_ms = 60_000;
            });
            let started = tokio::time::Instant::now();
            let error = waiting.tunnel.open().await.unwrap_err();
            assert!(error.message().contains("tailscale ssh"));
            assert_eq!(refusal(Err::<(), _>(error)), TunnelRefusalCode::ApprovalNeeded);
            assert_eq!(started.elapsed(), Duration::ZERO);
            assert!(waiting.ssh(0).killed.get());
            // A page anywhere but a known control plane is the server's own text: only the ordinary
            // timeout.
            let other = ask("https://phish.example/a/l1a2b3c4", |_| {});
            assert_eq!(other.refused().await, TunnelRefusalCode::Timeout);
            // Another control plane's page only by explicit policy.
            let own = ask("https://headscale.example.org/check/abc", |options| {
                options.approval_origins = vec!["https://headscale.example.org".to_owned()];
            });
            assert_eq!(own.refused().await, TunnelRefusalCode::ApprovalNeeded);
        });
    }
}

#[test]
fn reads_a_credential_list_also_after_lines_the_servers_shell_printed() {
    let listed = |text: &str| listed_json(text).map(|list| stringify(&list));
    let one = r#"[{"id":"a"}]"#;
    assert_eq!(listed("[]\n").as_deref(), Some("[]"));
    assert_eq!(listed(&format!("[1] Welcome\n[]\r\n{one}\n")).as_deref(), Some(one));
    // Among other text an empty list may be anything, and a list begins its line and ends the output.
    for none in ["Welcome\n[]", "Welcome [1]", "[1]\nBye", "{}", ""] {
        assert_eq!(listed(none), None, "{none:?}");
    }
    assert_eq!(listed(&format!("{}{one}", "[x\n".repeat(63))).as_deref(), Some(one));
    assert_eq!(listed(&format!("{}{one}", "[x\n".repeat(64))), None);
}
