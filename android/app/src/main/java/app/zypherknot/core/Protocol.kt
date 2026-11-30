package app.zypherknot.core

/**
 * Wire constants shared with the Rust core (crates/core).
 *
 * The Android side speaks the same control protocol (proto/control.proto);
 * a full prost-generated Kotlin client arrives with M1 clipboard/notifications.
 * Until then these constants keep the pairing entry point honest.
 */
object Protocol {
    /** Bumped only on breaking control-protocol changes (see core::PROTOCOL_VERSION). */
    const val PROTOCOL_VERSION: Int = 1

    /** Control-plane frame cap (mirrors core::protocol::MAX_FRAME_BYTES). */
    const val MAX_FRAME_BYTES: Int = 4 * 1024 * 1024

    /** Default control-plane port (mirrors core::discovery::DEFAULT_CONTROL_PORT). */
    const val DEFAULT_CONTROL_PORT: Int = 47891

    /** mDNS service type (mirrors core::discovery::SERVICE_TYPE). */
    const val SERVICE_TYPE: String = "_zypherknot._tcp.local."
}