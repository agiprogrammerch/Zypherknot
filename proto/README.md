Control-plane protobuf schema lives here (`control.proto`, M0.2).
Codegen runs in `zk-core`'s build script via `prost-build` (bundles protoc);
no hand-rolled message serialization.