# RustDeskMP dependency overrides

The two directories below are library sources. Their licenses are included next to the code. Do not use example or test material as production keys.

* [webrtc-dtls 0.12.0](https://github.com/rustdesk-org/webrtc/tree/e4e17990ea8342192d7164d3a8cadc48ef083d5b/dtls) at e4e17990ea8342192d7164d3a8cadc48ef083d5b, MIT or Apache-2.0. We keep the upstream RustDesk ICE, SCTP and WebRTC APIs. The DTLS package and its test hub reference webrtc-util at that same revision. Its manifest selects p256 and p384 0.14, sec1 0.8 and x25519-dalek 3. The only runtime source changes are the corresponding library API updates in src/curve/named_curve.rs and src/prf/mod.rs. The underlying implementations come from the maintained crates. Sample executables and example certificates are omitted. The original public test vectors in src/crypto/crypto_test.rs are compiled only for library tests. One whitespace-only line in conn_test.rs was trimmed.
* [keepawake 0.4.3](https://github.com/rustdesk-org/keepawake-rs/tree/64d568586dd16551d02120e19668d2b0fec8e3c9) at 64d568586dd16551d02120e19668d2b0fec8e3c9, MIT. The library source is unchanged. The manifest includes only the dependencies of the library. Omitting the unused CLI version script removes its git2 / libgit2-sys build dependencies.

Compare the library source against these revisions before a future refresh. Update the top-level Cargo.lock, run the DTLS library tests and test a real WebRTC connection in both directions. Remove an override when its upstream version includes equivalent fixes.
