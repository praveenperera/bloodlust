//! Groups of operations with the same boundary on the pinned Linux target

use super::{
    Callback,
    Coverage::{Complete, Invoke, Missing, Partial},
    Rule,
    inventory::{ENV, FS, NET, NONE, PROCESS, STDIO, rule},
};
use bloodlust_checker::{graph::UnknownReason, policy::Service};

// expand to exact paths so the binding test checks each spelling against the sysroot
macro_rules! families {
    ($($id:literal, $services:expr, $allocate:literal, $coverage:expr => {
        $($owner:literal: $($name:ident),+;)+
    })+) => {
        &[$($($(rule(concat!($owner, "::", stringify!($name)), $id, $services, $allocate, $coverage),)+)+)+]
    }
}

pub(super) const SERVICES: &[Rule] = families! {
    // the guard moves bytes remaining after a flush. The surrounding code calls the writer
    "support::buffer-data", NONE, false, Complete => {
        "alloc::io::buffered::bufreader::buffer::Buffer": backshift;
        "alloc::io::buffered::bufwriter::BufWriter::flush_buf::BufGuard": remaining;
        "<alloc::io::buffered::bufwriter::BufWriter::flush_buf::BufGuard as core::ops::drop::Drop>": drop;
        "core::slice::memchr": memrchr_aligned;
        // extends the layout of the two counts by the value size and rounds up for alignment
        "alloc::rcs::rc": rc_inner_layout_for_value_layout;
        // the guards restore the length or remove a byte range. Neither runs the predicate
        "<alloc::string::String::retain::SetLenOnDrop as core::ops::drop::Drop>": drop;
        "<alloc::string::Drain as core::ops::drop::Drop>": drop;
    }
    "net::tcp-accept", NET, false, Complete => {
        "<std::net::tcp::Incoming as core::iter::traits::iterator::Iterator>": next;
        "<std::net::tcp::IntoIncoming as core::iter::traits::iterator::Iterator>": next;
    }
    "net::unix", NET, false, Complete => {
        "<std::os::unix::net::listener::Incoming as core::iter::traits::iterator::Iterator>": next;
    }
    // take_fd opens /dev/null and duplicates the descriptor. Generic replacements
    // still run the argument's conversion, and can close an untyped descriptor
    "stdio::take-fd", &[Service::Fs, Service::Stdio], true, Complete => {
        "<std::io::stdio::Stdin as std::os::unix::io::StdioExt>": take_fd;
        "<std::io::stdio::StdinLock as std::os::unix::io::StdioExt>": take_fd;
        "<std::io::stdio::Stdout as std::os::unix::io::StdioExt>": take_fd;
        "<std::io::stdio::StdoutLock as std::os::unix::io::StdioExt>": take_fd;
        "<std::io::stdio::Stderr as std::os::unix::io::StdioExt>": take_fd;
        "<std::io::stdio::StderrLock as std::os::unix::io::StdioExt>": take_fd;
    }
    "stdio::replace-fd", STDIO, false, Missing(UnknownReason::RawFfi) => {
        "std::os::unix::io": replace_stdio_fd;
    }
    "support::borrow-descriptor", NONE, false, Complete => {
        "<std::fs::Dir as std::os::fd::owned::AsFd>": as_fd;
        "<std::io::pipe::PipeReader as std::os::fd::owned::AsFd>": as_fd;
        "<std::io::pipe::PipeWriter as std::os::fd::owned::AsFd>": as_fd;
        "<std::sys::fd::unix::FileDesc as std::os::fd::owned::AsFd>": as_fd;
        "<std::sys::net::connection::socket::unix::Socket as std::os::fd::owned::AsFd>": as_fd;
    }
    "support::bare-descriptor", NONE, false, Missing(UnknownReason::RawFfi) => {
        "<std::io::pipe::PipeReader as std::os::fd::raw::FromRawFd>": from_raw_fd;
        "<std::io::pipe::PipeWriter as std::os::fd::raw::FromRawFd>": from_raw_fd;
        "<std::sys::fd::unix::FileDesc as std::os::fd::raw::FromRawFd>": from_raw_fd;
        "std::sys::process::unix::common::Command": stdin, stdout, stderr;
    }
    "process::describe", NONE, true, Complete => {
        "std::sys::process::env::CommandEnv": set, remove;
        "std::sys::process::unix::common::Command": cwd, chroot, set_arg_0;
        "<std::process::Command as std::os::unix::process::CommandExt>": groups;
    }
    "process::describe", NONE, true, Missing(UnknownReason::DynamicDispatch) => {
        "std::sys::process::unix::common::Command": pre_exec;
    }
    "support::process-termination", NONE, false, Complete => {
        "std::process::ExitCode": exit_process;
    }
    "support::process-data", NONE, false, Complete => {
        "std::process::Command": env_clear, get_args, get_program, get_current_dir;
        "std::process::ExitStatusError": code, code_nonzero;
        "<std::process::ExitStatusError as std::os::unix::process::ExitStatusExt>": from_raw;
        "std::process::Output": exit_ok;
        "<std::process::CommandArgs as core::iter::traits::iterator::Iterator>": next;
        "<std::process::CommandEnvs as core::iter::traits::iterator::Iterator>": next;
        "<std::sys::process::env::CommandResolvedEnvs as core::iter::traits::iterator::Iterator>": next;
        "<std::env::Args as core::iter::traits::iterator::Iterator>": next;
        "<std::env::Vars as core::iter::traits::iterator::Iterator>": next;
        "<std::env::VarsOs as core::iter::traits::iterator::Iterator>": next;
    }
    "support::numeric-address", NONE, false, Complete => {
        "core::net::ip_addr::IpAddr": parse_ascii;
        "core::net::ip_addr::Ipv4Addr": parse_ascii;
        "core::net::ip_addr::Ipv6Addr": parse_ascii;
        "core::net::socket_addr::SocketAddr": parse_ascii;
        "core::net::socket_addr::SocketAddrV4": parse_ascii;
        "core::net::socket_addr::SocketAddrV6": parse_ascii;
    }
    "support::socket-data", NONE, false, Complete => {
        "std::os::unix::net::addr::SocketAddr": is_unnamed, as_pathname;
        "std::os::unix::net::addr": sockaddr_un;
        "std::os::unix::net::ancillary::SocketAncillary": add_creds, add_fds, messages;
        "<std::os::unix::net::ancillary::Messages as core::iter::traits::iterator::Iterator>": next;
        "<std::os::unix::net::ancillary::ScmCredentials as core::iter::traits::iterator::Iterator>": next;
        "<std::os::unix::net::ancillary::ScmRights as core::iter::traits::iterator::Iterator>": next;
    }
    "support::path-data", NONE, false, Complete => {
        "std::path::Path": _ends_with, _starts_with, _strip_prefix, components, extension, file_name,
            file_prefix, file_stem, into_path_buf, is_absolute, parent;
        "std::fs::Metadata": accessed, created, modified;
        "<std::fs::DirEntry as std::os::unix::fs::DirEntryExt2>": file_name_ref;
        "<std::env::SplitPathsRef as core::iter::traits::iterator::Iterator>": next;
        "<std::os::unix::fs::dirs::XdgDirs as core::iter::traits::iterator::Iterator>": next;
        "std::fs::dirs::HomeDirs": set_cache_home, set_config_home, set_data_home, set_state_home;
        "std::fs::dirs::MediaDirs": set_desktop, set_documents, set_downloads, set_music, set_pictures, set_videos;
        "<std::fs::dirs::HomeDirs as std::os::unix::fs::dirs::HomeDirsExt>": set_config_dirs, set_data_dirs, set_runtime_home;
        "<std::fs::dirs::MediaDirs as std::os::unix::fs::dirs::MediaDirsExt>": set_templates;
    }
    "alloc::path-copy", NONE, true, Complete => {
        "std::path::Path": _with_extension, _with_file_name, normalize_lexically, to_path_buf;
        "std::path::PathBuf": _add_extension;
        "<std::env::SplitPaths as core::iter::traits::iterator::Iterator>": next;
    }
    "alloc::lossy-text", NONE, true, Complete => {
        "alloc::string::String": from_utf8_lossy;
    }
    "fs::media-dirs", &[Service::Fs,Service::Env], true, Complete => {
        "<std::fs::dirs::MediaDirs as std::os::unix::fs::dirs::MediaDirsExt>": xdg;
    }
    "stdio::handle-io", STDIO, false, Complete => {
        "<std::sys::stdio::unix::Stderr as core::io::write::Write>": write;
    }
    "tls::register", NONE, true, Complete => {
        "std::io::stdio": set_output_capture, try_set_output_capture;
    }
    "stdio::lock", STDIO, false, Complete => {
        "std::io::stdio::Stdin": lines;
    }
    "support::time-arithmetic", NONE, false, Complete => {
        "std::time::SystemTime": saturating_add, saturating_sub, saturating_duration_since;
    }
    "support::once", NONE, false, Invoke(Callback::Once) => {
        "std::sync::once::Once": call_once, call_once_force;
    }
    "support::lock", NONE, false, Complete => {
        "std::sync::once::Once": wait, wait_force;
        "std::sys::sync::once::futex::Once": wait;
    }
    // a caught panic allocates its payload before the caller's guard closes
    "support::catch-unwind", NONE, true, Invoke(Callback::Catch) => {
        "std::panic": catch_unwind;
    }
    "support::lazy", NONE, false, super::Coverage::LazyFunction => {
        "std::sync::lazy_lock::LazyLock": force;
        "<std::sync::lazy_lock::LazyLock as core::ops::deref::Deref>": deref;
    }
    "tls::local-key", NONE, false, super::Coverage::PartialThreadLocal => {
        "std::thread::local::LocalKey": with, try_with, initialize_with, set, get, take, replace, update, with_borrow, with_borrow_mut;
    }
    "tls::register", NONE, false, Invoke(Callback::Local) => {
        "std::sys::thread_local::native::lazy::Storage": get_or_init_slow;
    }
    "tls::register", NONE, true, Complete => {
        // the eager path only updates its state and registers destroy::<T> for thread exit
        "std::sys::thread_local::native::eager::Storage": get_or_init_slow;
        "std::sys::thread_local::destructors::linux_like": register;
    }
    "support::panic-machinery", NONE, false, Complete => {
        "std::thread::local": panic_access_error;
        "std::sync::lazy_lock": panic_poisoned;
    }
    // the generic entry points convert paths and drop their arguments before returning
    "fs::metadata", FS, true, Partial => {
        "std::fs": exists;
    }
    "fs::metadata", FS, true, Complete => {
        "std::sys::fs": exists;
        "std::path::Path": try_exists, is_symlink, metadata, symlink_metadata;
    }
    "fs::path", FS, true, Complete => {
        "std::sys::fs": hard_link, symlink, read_link, canonicalize, rename_noreplace, set_permissions,
            set_permissions_nofollow, set_times, set_times_nofollow;
        "std::sys::fs::unix": chown, lchown, chroot, mkfifo;
        "std::path::Path": read_dir, read_link, canonicalize;
        "std::sys::fs::unix::dir::Dir": open, open_for_traversal, open_file, remove_file, rename,
            create_dir, open_dir, remove_dir, metadata, symlink_metadata;
    }
    "fs::handle-io", FS, false, Complete => {
        "<std::fs::File as std::os::unix::fs::FileExt>": read_at, read_buf_at, read_vectored_at, write_at, write_vectored_at;
        "std::fs::File": sync_all, sync_data, lock, lock_shared, try_lock, try_lock_shared, unlock,
            set_len, metadata, try_clone, set_permissions, set_times, set_modified;
        "std::fs::Dir": self_metadata, try_clone;
        "std::fs::DirEntry": metadata, file_type;
        "std::fs::ReadDir": dir;
        "std::sys::fs::unix": fchown;
    }
    "fs::read-dir", FS, true, Complete => {
        "<std::fs::ReadDir as core::iter::traits::iterator::Iterator>": next;
    }
    "env::current-dir", ENV, true, Complete => {
        "std::sys::paths::unix": chdir;
        "std::sys::path::unix": absolute;
        "std::path::Path": absolute;
    }
    // an absent or empty HOME falls back to getpwuid_r
    "env::home-dir", &[Service::Fs, Service::Env], true, Complete => {
        "std::env": home_dir;
        "<std::fs::dirs::HomeDirs as std::os::unix::fs::dirs::HomeDirsExt>": xdg;
    }
    "env::change", ENV, true, Complete => {
        "std::sys::env::unix": setenv, unsetenv;
    }
    "env::vars", ENV, true, Complete => {
        "std::process::Command": get_resolved_envs;
    }
    "process::id", PROCESS, false, Complete => {
        "std::process": id;
        "std::os::unix::process": parent_id;
    }
    "process::child", PROCESS, false, Complete => {
        "std::process::Child": kill, wait, try_wait;
        "<std::process::Child as std::os::unix::process::ChildExt>": send_signal, send_process_group_signal, kill_process_group;
    }
    "process::child", PROCESS, true, Complete => {
        "std::process::Child": wait_with_output;
    }
    // exec runs previously stored pre_exec callbacks in the calling process
    "process::exec", PROCESS, true, Missing(UnknownReason::DynamicDispatch) => {
        "<std::process::Command as std::os::unix::process::CommandExt>": exec;
    }
    "process::pipe-io", PROCESS, false, Complete => {
        "std::io::pipe": pipe;
    }
    "support::bare-descriptor", NONE, false, Missing(UnknownReason::RawFfi) => {
        "std::os::fd::owned::OwnedFd": try_clone;
        "std::os::fd::owned::BorrowedFd": try_clone_to_owned;
        "std::io::pipe::PipeReader": try_clone;
        "std::io::pipe::PipeWriter": try_clone;
    }
    "net::hostname", NET, true, Complete => {
        "std::net::hostname": hostname;
    }
    "net::socket", NET, false, Complete => {
        "std::net::tcp::TcpStream": peer_addr, local_addr, shutdown, try_clone, set_read_timeout,
            set_write_timeout, read_timeout, write_timeout, peek, set_linger, linger, set_keepalive,
            keepalive, set_nodelay, nodelay, set_ttl, ttl, set_hop_limit_v6, hop_limit_v6, take_error,
            set_nonblocking;
        "std::net::tcp::TcpListener": local_addr, try_clone, set_ttl, ttl, set_hop_limit_v6,
            hop_limit_v6, set_only_v6, only_v6, take_error, set_nonblocking;
        "std::net::udp::UdpSocket": peek_from, peer_addr, local_addr, try_clone, set_read_timeout,
            set_write_timeout, read_timeout, write_timeout, set_broadcast, broadcast,
            set_multicast_loop_v4, multicast_loop_v4, set_multicast_ttl_v4, multicast_ttl_v4,
            set_multicast_loop_v6, multicast_loop_v6, set_ttl, ttl, set_hop_limit_v6, hop_limit_v6,
            set_multicast_hop_limit_v6, multicast_hop_limit_v6, join_multicast_v4, join_multicast_v6,
            leave_multicast_v4, leave_multicast_v6, take_error, peek, set_nonblocking;
    }
    "net::unix", NET, false, Invoke(Callback::UnixPath) => {
        "std::os::unix::net::stream::UnixStream": connect;
        "std::os::unix::net::listener::UnixListener": bind;
        "std::os::unix::net::datagram::UnixDatagram": bind, connect, send_to, send_vectored_with_ancillary_to;
    }
    "net::unix", NET, false, Complete => {
        "std::os::unix::net::stream::UnixStream": connect_addr, pair, try_clone, local_addr, peer_addr,
            peer_cred, set_read_timeout, set_write_timeout, read_timeout, write_timeout,
            set_nonblocking, set_mark, take_error, shutdown, peek, recv_vectored_with_ancillary,
            send_vectored_with_ancillary;
        "std::os::unix::net::listener::UnixListener": bind_addr, accept, try_clone, local_addr,
            set_nonblocking, take_error;
        "std::os::unix::net::datagram::UnixDatagram": bind_addr, unbound, pair, connect_addr, try_clone,
            local_addr, peer_addr, recv_from, recv, recv_vectored_with_ancillary_from,
            recv_vectored_with_ancillary, send_to_addr, send, send_vectored_with_ancillary,
            set_read_timeout, set_write_timeout, read_timeout, write_timeout, set_nonblocking,
            set_mark, take_error, shutdown, peek, peek_from;
    }
    "alloc::path-copy", NONE, true, Complete => {
        "std::fs::DirEntry": path, file_name;
    }
};
