/// Upper bound for one gRPC message on the control-plane channel.
///
/// A full `SiteConfig` carries every site's rules; a deployment with a large
/// global IP group (hundreds of thousands of CIDRs) used to exceed tonic's
/// 4 MiB default and the agent could never sync. Both the server and the
/// agent client must raise their limits to this value.
pub const MAX_GRPC_MESSAGE_SIZE: usize = 64 * 1024 * 1024;

/// Generated gRPC code for PingWAF control plane protocol
#[allow(clippy::all)]
#[allow(warnings)]
pub mod control_plane {
    tonic::include_proto!("pingwaf");
}

// Re-export commonly used types at crate root for convenience
pub use control_plane::*;
