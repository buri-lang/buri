//! End-to-end tests for the in-memory WebSocket frame parser transport
//! (`TestSockets.diallingWire`, `TestSockets.writtenBytes`,
//! `TestWebSocketClient.maskSeed`, and `TestListen.acceptingWire`).

use std::process::Command;

#[test]
fn in_memory_websocket_wire_client_and_server() {
    let dir = crate::sweep::owned("native-websocket-wire", "suite");
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join("wire/test")).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    std::fs::write(
        repo.join("wire/BUILD.buri"),
        "library {\n    sources: [\"wire.buri\"]\n\n    test {\n        \
         sources: [\"test/wire_test.buri\"]\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("wire/lib.buri"),
        "from \"//wire/wire.buri\" export { ping };\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("wire/wire.buri"),
        "export fn ping(): Str {\n    \"pong\"\n}\n",
    )
    .unwrap();
    std::fs::write(repo.join("wire/test/wire_test.buri"), BURI_TEST_SOURCE).unwrap();

    for (backend, flags) in crate::e2e::build_modes() {
        let ran = crate::shared::ran_command(
            Command::new(env!("CARGO_BIN_EXE_buri"))
                .current_dir(&repo)
                .arg("test")
                .args(flags)
                .arg("//wire"),
        );
        assert!(
            ran.status == 0 && ran.stdout.contains("8 passed, 0 failed"),
            "{backend}: websocket wire suite failed:\nstdout:\n{}\nstderr:\n{}",
            ran.stdout,
            ran.stderr
        );
    }
}

const BURI_TEST_SOURCE: &str = r#"from "core/list" import * as list;
from "core/net/server" import * as server;
from "core/net/websocket" import * as websocket;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Listen, Response, Sockets, Tasks, WebSocketClient };
from "platform/effect/testing" import {
    alloc, listen, sockets, tasks, WireError, WireStep,
};

fn collectClient<C: Allocator + Sockets + WebSocketClient>(): websocket.Client<C, Str> {
    websocket.Client {
        url: "ws://example/socket",
        onOpen: fn(_c, _socket, _response) => "",
        onMessage: fn(c, _socket, seen, msg) => match (msg) {
            .Text(t) => seen.concat(c, t),
            .Binary(_) => seen,
        },
        onClose: fn(_c, _socket, seen, _reason) => seen,
    }
}

test "client parses 1-byte split across header, UTF-8 payload, and close frame" {
    let pushes = sockets();
    // Unmasked server text frame for "héllo" ([0x81, 0x06, 0x68, 0xc3, 0xa9, 0x6c, 0x6c, 0x6f])
    // followed by close 1000 ([0x88, 0x02, 0x03, 0xe8]), delivered 1 byte per read.
    let wire = pushes.diallingWire([
        .Chunk([0x81]),
        .Chunk([0x06]),
        .Chunk([0x68]),
        .Chunk([0xc3]),
        .Chunk([0xa9]),
        .Chunk([0x6c]),
        .Chunk([0x6c]),
        .Chunk([0x6f]),
        .Chunk([0x88]),
        .Chunk([0x02]),
        .Chunk([0x03]),
        .Chunk([0xe8]),
    ]);
    let ctx = context {
        Allocator: alloc(),
        Sockets: pushes,
        WebSocketClient: wire,
    };

    let closed = websocket.connect(ctx, collectClient());
    assert.equal(closed, .Ok((.Normal, "héllo")));
}

test "client parses 1-byte split across 16-bit extended payload length" {
    let pushes = sockets();
    let payload: [U8] = list.repeat(alloc(), 0x61, 126);
    // Unmasked server text frame with 16-bit extended length 126: [0x81, 0x7e, 0x00, 0x7e]
    let wire = pushes.diallingWire([
        .Chunk([0x81]),
        .Chunk([0x7e]),
        .Chunk([0x00]),
        .Chunk([0x7e]),
        .Chunk(payload),
        .Chunk([0x88, 0x02, 0x03, 0xe8]),
    ]);
    let ctx = context {
        Allocator: alloc(),
        Sockets: pushes,
        WebSocketClient: wire,
    };

    let closed = websocket.connect(ctx, collectClient());
    match (closed) {
        .Ok(ended) => {
            assert.equal(ended.0, .Normal);
            assert.equal(ended.1.length(), 126);
        },
        .Err(_) => assert.equal(true, false),
    }
}

test "client reassembles fragmented frames and replies to ping with pong in writtenBytes" {
    let pushes = sockets();
    let wire = pushes.diallingWire([
        // Fragment 1: FIN=0, opcode=Text, "hel"
        .Chunk([0x01, 0x03, 0x68, 0x65, 0x6c]),
        // Control frame mid-message: Ping "xy"
        .Chunk([0x89, 0x02, 0x78, 0x79]),
        // Fragment 2: FIN=1, opcode=Continuation, "lo"
        .Chunk([0x80, 0x02, 0x6c, 0x6f]),
        // Close 1000
        .Chunk([0x88, 0x02, 0x03, 0xe8]),
    ]).maskSeed(11);
    let ctx = context {
        Allocator: alloc(),
        Sockets: pushes,
        WebSocketClient: wire,
    };

    let closed = websocket.connect(ctx, websocket.Client {
        url: "ws://example/socket",
        onOpen: fn(_c, socket, _response) => (socket, ""),
        onMessage: fn(c, _socket, state, msg) => match (msg) {
            .Text(t) => (state.0, state.1.concat(c, t)),
            .Binary(_) => state,
        },
        onClose: fn(_c, _socket, state, _reason) => state,
    });
    match (closed) {
        .Ok(ended) => {
            assert.equal(ended.0, .Normal);
            let sock = (ended.1).0;
            let seen = (ended.1).1;
            assert.equal(seen, "hello");
            let raw = pushes.writtenBytes(sock);
            // First outbound frame is a masked Pong (0x8a, 0x82, 4-byte mask, 2 masked bytes).
            assert.equal(raw.length() >= 8, true);
            assert.equal(raw.get(0), .Some(0x8a));
            assert.equal(raw.get(1), .Some(0x82));
        },
        .Err(_) => assert.equal(true, false),
    }
}

test "client closes with Abnormal on mid-frame ConnectionReset and Eof" {
    let pushesA = sockets();
    let ctxA = context {
        Allocator: alloc(),
        Sockets: pushesA,
        WebSocketClient: pushesA.diallingWire([
            .Chunk([0x81, 0x05, 0x68, 0x65]),
            .Fail(.ConnectionReset),
        ]),
    };
    assert.equal(websocket.connect(ctxA, collectClient()), .Ok((.Abnormal, "")));

    let pushesB = sockets();
    let ctxB = context {
        Allocator: alloc(),
        Sockets: pushesB,
        WebSocketClient: pushesB.diallingWire([
            .Chunk([0x81, 0x05, 0x68, 0x65]),
            .Eof,
        ]),
    };
    assert.equal(websocket.connect(ctxB, collectClient()), .Ok((.Abnormal, "")));
}

fn runSeededClient(seed: Int): [U8] {
    let pushes = sockets();
    let wire = pushes.diallingWire([
        .Chunk([0x88, 0x02, 0x03, 0xe8]),
    ]).maskSeed(seed);
    let ctx = context {
        Sockets: pushes,
        WebSocketClient: wire,
    };
    let closed = websocket.connect(ctx, websocket.Client {
        url: "ws://example/socket",
        onOpen: fn(c, socket, _response) => {
            let _ = socket.send(c, .Text("hello"));
            socket
        },
        onMessage: fn(_c, _socket, s, _msg) => s,
        onClose: fn(_c, _socket, s, _reason) => s,
    });
    match (closed) {
        .Ok(ended) => pushes.writtenBytes(ended.1),
        .Err(_) => [],
    }
}

test "client maskSeed produces identical writtenBytes across runs" {
    let first = runSeededClient(42);
    let second = runSeededClient(42);
    let different = runSeededClient(43);

    assert.equal(first.length() > 0, true);
    assert.equal(first, second);
    assert.equal(first == different, false);
}

test "server parses fragmented masked client frames through server.run and writes unmasked frames" {
    let pushes = sockets();
    // Masked fragmented client text frame for "ok":
    // Fragment 1 (FIN=0, Text, len=1, key=[0x37,0xfa,0x21,0x3d], 'o'^0x37=0x58) split across chunks.
    // Fragment 2 (FIN=1, Cont, len=1, key=[0x12,0x34,0x56,0x78], 'k'^0x12=0x79).
    // Client close 1000 (masked with [0x10,0x20,0x30,0x40]: [0x03^0x10=0x13, 0xe8^0x20=0xc8]).
    let listener = listen(pushes).acceptingWire("/socket", [
        .Chunk([0x01, 0x81, 0x37, 0xfa]),
        .Chunk([0x21, 0x3d, 0x58]),
        .Chunk([0x80, 0x81, 0x12, 0x34, 0x56, 0x78, 0x79]),
        .Chunk([0x88, 0x82, 0x10, 0x20, 0x30, 0x40, 0x13, 0xc8]),
    ]);
    let ctx = context {
        Allocator: alloc(),
        Listen: listener,
        Sockets: pushes,
        Tasks: tasks(),
    };
    let app = server.Server {
        port: 0,
        onRequest: fn(_c, _req) => Response { status: 404, headers: [], body: [] },
        websocket: .Some(server.WebSocket {
            path: "/socket",
            onOpen: fn(_c, socket, _req) => (socket, ""),
            onMessage: fn(c, socket, state, msg) => match (msg) {
                .Text(t) => {
                    let _ = socket.send(c, .Text(t));
                    (state.0, state.1.concat(c, t))
                },
                .Binary(_) => state,
            },
            onClose: fn(_c, _socket, state, _reason) => state,
        }),
    };
    let bound = server.bind(ctx, app);
    match (bound) {
        .Ok(opened) => {
            let outcome = server.run(ctx, opened, app);
            match (outcome) {
                .Ok(.Some(finalState)) => {
                    assert.equal(finalState.1, "ok");
                    let raw = pushes.writtenBytes(finalState.0);
                    // Exact unmasked server text frame "ok" + unmasked close 1000.
                    assert.equal(raw, [0x81, 0x02, 0x6f, 0x6b, 0x88, 0x02, 0x03, 0xe8]);
                },
                _ => assert.equal(true, false),
            }
        },
        .Err(_) => assert.equal(true, false),
    }
}

test "server.serve handles accepted wire connection cleanly" {
    let pushes = sockets();
    let listener = listen(pushes).acceptingWire("/socket", [
        .Chunk([0x81, 0x82, 0x37, 0xfa]),
        .Chunk([0x21, 0x3d, 0x58, 0x91]),
        .Eof,
    ]);
    let ctx = context {
        Allocator: alloc(),
        Listen: listener,
        Sockets: pushes,
        Tasks: tasks(),
    };
    let outcome = server.serve(ctx, server.Server {
        port: 0,
        onRequest: fn(_c, _req) => Response { status: 404, headers: [], body: [] },
        websocket: .Some(server.WebSocket {
            path: "/socket",
            onOpen: fn(_c, _socket, _req) => (),
            onMessage: fn(c, socket, _state, msg) => match (msg) {
                .Text(t) => {
                    let _ = socket.send(c, .Text(t));
                    ()
                },
                .Binary(_) => (),
            },
            onClose: fn(_c, _socket, _state, _reason) => (),
        }),
    });
    assert.equal(outcome.isOk(), true);
    assert.equal(pushes.sent().length(), 1);
}

test "high-level sockets().dialling still works alongside diallingWire" {
    let pushes = sockets();
    let ctx = context {
        Allocator: alloc(),
        Sockets: pushes,
        WebSocketClient: pushes.dialling([.Text("one"), .Text("two")]),
    };
    let closed = websocket.connect(ctx, collectClient());
    assert.equal(closed, .Ok((.Normal, "onetwo")));
}
"#;
