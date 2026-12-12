# rpi-node-network

The Rust library builds the isolated EasyTier host and client configurations
and schedules bounded route attempts. It has no plugin, UI, service domains,
login, or persistent credential storage. The supervisor calls the Rust API.
The Dart companion package uses the same library built with the mobile feature.

An app implements MeshBinding, passes its enabled endpoints to EasyTierLink,
and uses pinnedNodeClient with the link's routes. Close the HTTP client before
closing the link. The application validates enrollment, authenticates the node,
persists bindings and decides when a credential is no longer valid.

Only transport failures can advance the schedule. The same origin and TLS
fingerprint are required on every attempt. One selector serializes forwards per
client, retains the last successful endpoint by identity and discards a failed
instance before opening the next. HTTP requests are never replayed here.
Diagnostics describe the selected mode and position, not measured transit.

On Android bundle librpi_node_network.so and libeasytier_ffi.so for the same ABI.
Other hosts may initialize NodeNetwork with trusted dynamic library handles.
The SDK must be the sole owner of the EasyTier instance registry in its isolate.
The native v1 call is synchronous and retains no pointers. Never log its input
or output, which can include the device credential.

Run cargo test -p rpi-node-network --features mobile from the extension workspace.
