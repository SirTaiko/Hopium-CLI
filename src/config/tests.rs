use super::{ConfigSchema, Document, SCHEMA};
use serde_json::{Value, json};

#[test]
fn management_listener_accepts_integer_notations_without_truncating_ports() {
    for port in [
        "8000", "8000.0", "8e3", "0", "-1", "0.5", "8000.01", "65536",
    ] {
        let text = format!(
            r#"{{"services":[{{"type":"api","listen":"::1","listen_port":{port},"secret":"test"}}]}}"#
        );
        let result = Document::parse(&text);
        if matches!(port, "8000" | "8000.0" | "8e3") {
            assert_eq!(result.unwrap().api.unwrap().port(), 8000);
        } else {
            assert!(result.is_err(), "{port}");
        }
    }
}

#[test]
fn management_listener_conflicts_with_tcp_but_not_dynamic_ports() {
    for (listen, port, clash) in [
        ("127.0.0.1", 8000, true),
        ("0.0.0.0", 8000, true),
        ("127.0.0.1", 0, false),
        ("127.0.0.2", 8000, false),
        ("::1", 8000, false),
    ] {
        let config = json!({
            "inbounds":[{"type":"mixed","listen":listen,"listen_port":port}],
            "services":[{"type":"api","listen":"127.0.0.1","listen_port":8000.0,"secret":"test"}]
        });
        let result = Document::parse(&config.to_string());
        if clash {
            assert_eq!(
                result.err().expect("expected conflict").path,
                "$/inbounds/0/listen_port"
            );
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn dns_transport_names_allow_one_root_label_only() {
    for (host, valid) in [
        ("dns.test", true),
        ("dns.test.", true),
        ("dns..test", false),
        ("dns.test..", false),
        ("dns.test...", false),
    ] {
        let text = json!({"dns":{"servers":[
            {"type":"udp","server":host,"domain_resolver":"boot"},
            {"type":"local","tag":"boot"}
        ]}})
        .to_string();
        assert_eq!(Document::parse(&text).is_ok(), valid, "{host}");
    }
}

#[test]
fn no_tcp_stack_selector_in_native_configuration() {
    let mut config = json!({
        "inbounds":[{"type":"tun","address":["192.0.2.1/32","2001:db8::1/128"]}],
        "outbounds":[{"type":"direct"}]
    });
    assert!(ConfigSchema::validate(&config).is_ok());
    #[cfg(feature = "tun")]
    Document::parse(&config.to_string()).unwrap();
    for value in ["system", "smoltcp", "native", ""] {
        config["inbounds"][0]["stack"] = json!(value);
        assert!(ConfigSchema::validate(&config).is_err());
        let err = Document::parse(&config.to_string()).err().unwrap();
        assert_eq!(err.path, "$/inbounds/0/stack");
        assert!(err.message.contains("remove stack"));
    }
}

#[test]
fn compiled_schema_matches_runtime_validator() {
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let runtime = jsonschema::validator_for(&schema).unwrap();
    let check = |value: &Value, valid: bool| {
        assert_eq!(runtime.is_valid(value), valid);
        assert_eq!(ConfigSchema::validate(value).is_ok(), valid);
    };

    // Exercise the same recursive references and conditional keywords
    // used by the CLI.
    for fixture in [
        include_str!("../../tests/fixtures/profiles/role.json"),
        include_str!("../../tests/fixtures/profiles/legacy.json"),
        include_str!("../../tests/fixtures/profiles/legacy-hy2.json"),
    ] {
        let mut value: Value = serde_json::from_str(fixture).unwrap();
        check(&value, false);
        let tun = value["inbounds"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|i| i["type"] == "tun")
            .unwrap();
        assert_eq!(
            tun.as_object_mut().unwrap().remove("stack"),
            Some(json!("system"))
        );
        check(&value, true);
        value["outbounds"][0]["unknown"] = json!(true);
        check(&value, false);
    }
    let mut rule = json!({"network":"tcp"});
    for _ in 0..6 {
        rule = json!({"type":"logical","mode":"and","rules":[rule]});
    }
    let mut config = json!({"route":{"rules":[rule]}});
    check(&config, true);
    config["route"]["rules"][0]["rules"][0]["mode"] = json!("invalid");
    check(&config, false);
    for value in [
        json!({"inbounds":[{"type":"socks","listen_port":65536}]}),
        json!({"outbounds":[{"type":"selector","outbounds":["a","a"]}]}),
        json!({"optimisation":"invalid"}),
        json!({"dns":{"rules":[]}}),
    ] {
        check(&value, false);
    }
}

#[test]
fn quic_peer_limit_has_listener_specific_errors() {
    let mut doc = json!({"inbounds":[{"type":"hysteria2","users":[{"password":"fixture"}],"tls":{"enabled":true}, "quic_peer_limit":65535}]});
    let schema: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
    let validate = jsonschema::validator_for(&schema).unwrap();
    assert!(validate.is_valid(&doc));
    for v in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!(65536),
        json!("32"),
        json!(false),
        json!(null),
        json!({}),
        json!([]),
    ] {
        doc["inbounds"][0]["quic_peer_limit"] = v;
        assert!(!validate.is_valid(&doc));
        assert_eq!(
            Document::parse(&doc.to_string()).err().unwrap().path,
            "$/inbounds/0/quic_peer_limit"
        );
    }
    for (section, typ) in [
        ("inbounds", "socks"),
        ("outbounds", "direct"),
        ("outbounds", "hysteria2"),
    ] {
        let v = json!({(section):[{"type":typ,"quic_peer_limit":1}]});
        assert_eq!(
            Document::parse(&v.to_string()).err().unwrap().path,
            format!("$/{section}/0/quic_peer_limit")
        );
    }
}

#[test]
fn invalid_config_paths_and_redaction() {
    for (value, path) in [
        (
            r#"{"outbounds":[{"type":"direct","tls":{"private_key":"never-print"}}]}"#,
            "$/outbounds/0/tls",
        ),
        (
            r#"{"outbounds":[{"type":"selector","tag":"s","outbounds":["s"]}]}"#,
            "$/outbounds/0/outbounds",
        ),
        (
            r#"{"outbounds":[{"type":"selector","outbounds":["missing"]}]}"#,
            "$/outbounds/0/outbounds/0",
        ),
        (
            r#"{"inbounds":[{"type":"mixed","tag":"x"},{"type":"socks","tag":"x"}]}"#,
            "$/inbounds/1/tag",
        ),
        (
            r#"{"inbounds":[{"type":"http","listen_port":80},{"type":"mixed","listen":"0.0.0.0","listen_port":80}]}"#,
            "$/inbounds/1/listen_port",
        ),
        (r#"{"route":{"final":"never-print"}}"#, "$/route/final"),
        (
            r#"{"dns":{"servers":[{"type":"udp","server":"127.0.0.1","detour":"unknown"}]}}"#,
            "$/dns/servers/0/detour",
        ),
    ] {
        let e = Document::parse(value).err().unwrap();
        assert_eq!(e.path, path, "{e}");
        assert!(!e.to_string().contains("never-print"));
    }
    assert!(Document::parse(r#"{"route":{},"route":{}}"#).is_err());
    Document::parse(
        r#"{"inbounds":[{"type":"mixed","tag":"a"}],"outbounds":[{"type":"direct","tag":"a"}]}"#,
    )
    .unwrap();
}

#[test]
fn fast_open_is_a_boolean_hysteria_outbound_option_only() {
    let mut cfg = json!({"outbounds":[{"type":"direct"}]});
    assert!(Document::parse(&cfg.to_string()).is_ok());
    cfg["outbounds"][0]["fast_open"] = json!(true);
    assert!(Document::parse(&cfg.to_string()).is_err());
    let mut hy = json!({"outbounds":[{"type":"hysteria2","server":"127.0.0.1",
        "server_port":8443,"password":"test","tls":{"enabled":true,"server_name":"localhost"}}]});
    assert!(Document::parse(&hy.to_string()).is_ok());
    hy["outbounds"][0]["fast_open"] = json!("true");
    assert!(Document::parse(&hy.to_string()).is_err());
}

#[test]
fn receive_buffer_is_a_linux_only_hysteria_outbound_option() {
    let mut profile = json!({"outbounds":[{
        "type":"hysteria2", "server":"127.0.0.1", "server_port":443,
        "password":"fixture", "tls":{"enabled":true, "server_name":"localhost"},
        "udp_receive_buffer_size":1048576
    }]});
    assert_eq!(
        Document::parse(&profile.to_string()).is_ok(),
        cfg!(target_os = "linux")
    );
    for rejected in [0, 1_073_741_824] {
        profile["outbounds"][0]["udp_receive_buffer_size"] = json!(rejected);
        assert!(Document::parse(&profile.to_string()).is_err());
    }
    profile["outbounds"][0] = json!({"type":"direct", "udp_receive_buffer_size":65536});
    assert!(Document::parse(&profile.to_string()).is_err());
}

#[test]
fn transport_options_remain_scoped_and_typed() {
    for doc in [
        json!({"outbounds":[{"type":"direct", "quic_stream_receive_window":262144}]}),
        json!({"inbounds":[{"type":"hysteria2","users":[{"password":"fixture"}],"tls":{"enabled":true},"udp_receive_thread":1}]}),
    ] {
        assert!(ConfigSchema::validate(&doc).is_err());
    }
}

#[test]
fn parallel_intake_is_a_boolean_for_hy_listeners_only() {
    let schema =
        jsonschema::validator_for(&serde_json::from_str::<Value>(SCHEMA).unwrap()).unwrap();
    let mut doc = json!({"inbounds":[{"type":"hysteria2","users":[{"password":"fixture"}],"tls":{"enabled":true}}]});
    for value in [
        json!(false),
        json!(true),
        json!(0),
        json!("true"),
        json!(null),
        json!([]),
    ] {
        doc["inbounds"][0]["udp_parallel_intake"] = value.clone();
        assert_eq!(schema.is_valid(&doc), value.is_boolean());
        assert_eq!(ConfigSchema::validate(&doc).is_ok(), value.is_boolean());
    }
    for (section, typ) in [
        ("inbounds", "socks"),
        ("outbounds", "direct"),
        ("outbounds", "hysteria2"),
    ] {
        let v = json!({(section):[{"type":typ,"udp_parallel_intake":true}]});
        assert!(Document::parse(&v.to_string()).is_err());
    }
}

#[cfg(all(feature = "hysteria2-inbound", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn intake_switch_reaches_the_tagged_and_implicit_listeners() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let mut entry = json!({"type":"hysteria2","users":[{"password":"fixture"}],"udp_sockets":2,
        "udp_receive_thread":true,"tls":{"enabled":true,"certificate":[cert.cert.pem()],"key":[cert.signing_key.serialize_pem()]}});
    let mut doc = json!({"inbounds":[entry.clone()]});
    entry["tag"] = json!("second");
    entry["udp_parallel_intake"] = json!(true);
    doc["inbounds"].as_array_mut().unwrap().push(entry);
    let build = |d: &Value| Document::parse(&d.to_string()).unwrap().config;
    let engine = hopium_core::Engine::start(build(&doc)).await.unwrap();
    assert_eq!(engine.hysteria2_intake("0").unwrap().readers(), 0);
    assert_eq!(engine.hysteria2_intake("second").unwrap().readers(), 2);
    doc["inbounds"][1]["quic_peer_limit"] = json!(2048);
    assert_eq!(
        engine.apply(build(&doc)).await.unwrap(),
        hopium_core::Apply::Applied(2)
    );
    doc["inbounds"][0]["udp_parallel_intake"] = json!(true);
    assert_eq!(
        engine.apply(build(&doc)).await.unwrap(),
        hopium_core::Apply::RestartRequired
    );
    assert_eq!(engine.status().revision, 2);
    engine.shutdown().await;
    let second = hopium_core::Engine::start(build(&doc)).await.unwrap();
    assert_eq!(second.hysteria2_intake("0").unwrap().readers(), 2);
    second.shutdown().await;
}

#[cfg(all(feature = "hysteria2-inbound", target_os = "linux"))]
#[test]
fn server_udp_defaults_and_explicit_json_overrides() {
    use hopium_core::{Apply, Engine};
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let entry = json!({"type":"hysteria2","tag":"auto","users":[{"password":"fixture"}],"tls":{"enabled":true,
        "certificate":[identity.cert.pem()],"key":[identity.signing_key.serialize_pem()]}});
    let schema =
        jsonschema::validator_for(&serde_json::from_str::<Value>(SCHEMA).unwrap()).unwrap();
    for (workers, sockets, dedicated, readers) in [(2, 6, true, 0), (6, 4, true, 0)] {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut manual = entry.clone();
            manual["tag"] = json!("off");
            manual["udp_parallel_intake"] = json!(false);
            let mut original = entry.clone();
            original["tag"] = json!("original");
            original["udp_sockets"] = json!(workers.min(4));
            original["udp_receive_thread"] = json!(workers >= 4);
            original["udp_parallel_intake"] = json!(false);
            let mut doc =
                json!({"optimisation":"server","inbounds":[entry.clone(),manual,original]});
            assert!(schema.is_valid(&doc));
            let parse = |v: &Value| Document::parse(&v.to_string()).unwrap().config;
            let engine = Engine::start(parse(&doc)).await.unwrap();
            let a = engine.hysteria2_intake("auto").unwrap();
            let b = engine.hysteria2_intake("off").unwrap();
            let c = engine.hysteria2_intake("original").unwrap();
            assert_eq!(
                (a.sockets(), a.dedicated(), a.readers(), a.requested()),
                (sockets, dedicated, readers, readers > 0)
            );
            assert_eq!(
                (b.sockets(), b.dedicated(), b.readers(), b.requested()),
                (sockets, dedicated, 0, false)
            );
            assert_eq!(
                (c.sockets(), c.dedicated(), c.readers()),
                (workers.min(4), workers >= 4, 0)
            );
            doc["inbounds"][1]["udp_parallel_intake"] = json!(true);
            assert_eq!(
                engine.apply(parse(&doc)).await.unwrap(),
                Apply::RestartRequired
            );
            engine.shutdown().await;
            let next = Engine::start(parse(&doc)).await.unwrap();
            let request = next.hysteria2_intake("off").unwrap();
            assert!(request.requested());
            assert_eq!(request.sockets(), workers.min(4));
            assert_eq!(request.readers(), if workers == 6 { 4 } else { 0 });
            assert_eq!(request.fallback().is_some(), workers == 2);
            next.shutdown().await;
        });
    }
}
