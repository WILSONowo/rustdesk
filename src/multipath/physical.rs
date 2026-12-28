//! Select only an operational hardware interface with a default route.
//! No route updates, adapter names or persistent interface identifiers.
use hbb_common::{config::{self,Config}, tokio::{self, net::TcpSocket, time::timeout}, ResultType, Stream};
use std::{net::SocketAddr, time::Duration};
static EXTRA: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
fn policy() -> bool {
    cfg!(any(windows,target_os="linux",target_os="android")) && !config::use_ws()
        && !Config::is_proxy() && Config::get_socks().is_none()
        && Config::get_option(base::config::keys::OPTION_ENABLE_PHYSICAL_DIRECT) != "N"
}

pub(crate) fn allowed() -> bool {
    policy() && !crate::is_udp_disabled()
}

#[cfg(any(windows,test))]
fn eligible(kind:u32, flags:u8, up:bool, prefix:u8)->bool {
    matches!(kind,6|71) && flags & 1 != 0 && up && prefix==0
}

#[cfg(windows)]
pub(super) fn bind(udp:&impl std::os::windows::io::AsRawSocket,v6:bool)->bool {
    use std::os::windows::io::AsRawSocket;
    use windows::Win32::{NetworkManagement::IpHelper::*,Networking::WinSock::*};
    let family=if v6 { AF_INET6 } else { AF_INET };
    let mut ptr=std::ptr::null_mut();
    // SAFETY: the OS owns this variable-length table until FreeMibTable.
    // Read at most NumEntries and keep no pointers after enumeration.
    unsafe {
        if GetIpForwardTable2(family,&mut ptr).is_err() || ptr.is_null(){return false}
        let rows=std::slice::from_raw_parts(std::ptr::addr_of!((*ptr).Table).cast::<MIB_IPFORWARD_ROW2>(),(*ptr).NumEntries as usize);
        let mut best=None;
        for route in rows.iter().filter(|r| r.DestinationPrefix.PrefixLength==0 && r.ValidLifetime!=0) {
            let mut info=MIB_IF_ROW2::default();
            info.InterfaceLuid=route.InterfaceLuid;
            if GetIfEntry2(&mut info).is_err() || !eligible(info.Type,info.InterfaceAndOperStatusFlags._bitfield,info.OperStatus.0==1,route.DestinationPrefix.PrefixLength){continue}
            let mut ip=MIB_IPINTERFACE_ROW::default();
            ip.InterfaceLuid=route.InterfaceLuid;
            ip.Family=family;
            if GetIpInterfaceEntry(&mut ip).is_err(){continue}
            let cost=(ip.Metric.saturating_add(route.Metric),route.InterfaceIndex);
            if best.is_none_or(|old|cost<old){best=Some(cost)}
        }
        FreeMibTable(ptr.cast());
        let Some((_,index))=best else{return false};
        if index==0 || !policy(){return false}
        let (level,opt,idx)=if v6 {(IPPROTO_IPV6,IPV6_UNICAST_IF,index.to_ne_bytes())}else{(IPPROTO_IP,IP_UNICAST_IF,index.to_be_bytes())};
        setsockopt(SOCKET(udp.as_raw_socket() as usize),level.0,opt,Some(&idx))==0
    }
}

#[cfg(test)]
#[test]
fn hardware_only() {
    assert!(eligible(71,1,true,0) && eligible(6,1,true,0));
    assert!(!eligible(6,0,true,0) && !eligible(131,1,true,0));
    assert!(!eligible(71,1,false,0) && !eligible(6,1,true,24));
}

#[cfg(any(target_os="linux",test))]
fn default_route(line: &str, v6: bool) -> Option<(&str, u32)> {
    let c:Vec<_> = line.split_ascii_whitespace().collect();
    let (dev,cost) = if v6 {
        if c.len()!=10 || c[0]!="0".repeat(32) || c[1]!="00" || c[3]!="00"
            || u32::from_str_radix(c[8],16).ok()? & 0x201 != 1 {return None}
        (c[9],u32::from_str_radix(c[5],16).ok()?)
    } else {
        if c.len()<8 || c[1]!="00000000" || c[7]!="00000000"
            || u32::from_str_radix(c[3],16).ok()? & 0x201 != 1 {return None}
        (c[0],c[6].parse().ok()?)
    };
    (!dev.is_empty() && !dev.contains('/') && dev!="." && dev!="..").then_some((dev,cost))
}

#[cfg(target_os="linux")]
pub(super) fn bind(socket:&impl std::os::fd::AsRawFd,v6:bool)->bool {
    use hbb_common::libc;
    use std::fs::read_to_string;
    let Ok(table)=read_to_string(if v6 {"/proc/net/ipv6_route"} else {"/proc/net/route"}) else{return false};
    let Some((name,_))=table.lines().filter_map(|line|default_route(line,v6)).filter(|(dev,_)|{
        let p=std::path::Path::new("/sys/class/net").join(dev);
        p.join("device").exists() && read_to_string(p.join("type")).is_ok_and(|v|v.trim()=="1")
            && read_to_string(p.join("operstate")).is_ok_and(|v|v.trim()=="up")
    }).min_by_key(|(_,cost)|*cost) else{return false};
    let Ok(name)=std::ffi::CString::new(name) else{return false};
    // SAFETY: name is NUL-terminated and the socket stays live during setsockopt.
    unsafe {libc::setsockopt(socket.as_raw_fd(),libc::SOL_SOCKET,libc::SO_BINDTODEVICE,
        name.as_ptr().cast(),name.as_bytes_with_nul().len() as _) == 0}
}

#[cfg(target_os="android")]
pub(super) fn bind(socket:&impl std::os::fd::AsRawFd,_v6:bool)->bool {
    // The platform checks its active network, VPN and metering policy. Never change the process default.
    scrap::android::call_main_service_get_by_name(&format!("rev_bind:{}",socket.as_raw_fd()))
        .is_ok_and(|r|r=="ok")
}

#[cfg(not(any(windows,target_os="linux",target_os="android")))]
pub(super) fn bind<T>(_:&T,_:bool)->bool {false}

fn trusted(host:&str)->bool {
    let relay=Config::get_option("relay-server");
    let configured=!relay.is_empty() && hbb_common::socket_client::check_port(relay,config::RELAY_PORT)==host;
    !host.is_empty() && !crate::common::is_public(host)
        && (configured || Config::get_rendezvous_server()==host) && !host.contains("://")
        && crate::common::get_rs_pk(&Config::get_option(base::config::keys::OPTION_KEY)).is_some()
}

fn eligible_addr(a:SocketAddr)->bool {
    a.port()>=1024 && super::probe::routable(a.ip())
}

// Race TCP handshakes only. Only the selected stream may carry a registration or a relay request.
pub(crate) async fn signal(host:&str, ms:u64)->ResultType<Stream>{
    use hbb_common::socket_client::connect_tcp;
    let normal=connect_tcp(host,ms);
    if !policy() || !trusted(host) {return normal.await}
    let Ok(permit)=EXTRA.try_acquire() else{return normal.await};
    let alternative=async {
        let addr=tokio::net::lookup_host(host).await.ok()?.next()?;
        if !eligible_addr(addr){return None}
        let socket=tokio::task::spawn_blocking(move ||{
            let _permit=permit;
            let s=if addr.is_ipv6(){TcpSocket::new_v6()}else{TcpSocket::new_v4()}.ok()?;
            if !bind(&s,addr.is_ipv6()){return None}
            s.set_reuseaddr(true).ok()?;
            #[cfg(target_os="linux")]
            s.set_reuseport(true).ok()?;
            s.bind(Config::get_any_listen_addr(addr.is_ipv4())).ok()?;
            Some(s)
        }).await.ok()??;
        if !policy() || !trusted(host){return None}
        let stream=socket.connect(addr).await.ok()?;
        stream.set_nodelay(true).ok()?;
        let local=stream.local_addr().ok()?;
        Some(Stream::Tcp(hbb_common::tcp::FramedStream::from(stream,local)))
    };
    let extra=timeout(Duration::from_millis(ms.min(1500)),alternative);
    tokio::pin!(normal,extra);
    tokio::select! {
        biased;
        result=&mut extra=>match result {
            Ok(Some(s)) if policy() && trusted(host)=>Ok(s),
            _=>normal.await,
        },
        result=&mut normal=> {
            let grace=if result.is_ok(){12}else{350};
            match timeout(Duration::from_millis(grace),extra).await {
                Ok(Ok(Some(s))) if policy() && trusted(host)=>Ok(s),
                _=>result
            }
        }
    }
}

// A registration has a single owner. Revert to the ordinary socket on its first timeout.
pub(crate) async fn registration(host:&str, target:&hbb_common::TargetAddr<'_>)->Option<hbb_common::udp::FramedSocket>{
    let hbb_common::TargetAddr::Ip(addr)=target else{return None};
    if !allowed() || !trusted(host) || !eligible_addr(*addr){return None}
    let permit=EXTRA.try_acquire().ok()?;
    let v6=addr.is_ipv6();
    let sock=hbb_common::udp::FramedSocket::new(Config::get_any_listen_addr(!v6)).await.ok()?;
    let selected=tokio::task::spawn_blocking(move ||{
        let _permit=permit;
        let hbb_common::udp::FramedSocket::Direct(ref u)=sock else{return None};
        bind(u.get_ref(),v6).then_some(sock)
    }).await.ok()??;
    (allowed() && trusted(host)).then_some(selected)
}

#[cfg(test)]
#[test]
fn mp64_reject_private_synthetic_and_nondefault(){
    assert_eq!(default_route("eth0 00000000 01020304 0003 0 0 45 00000000",false),Some(("eth0",45)));
    assert!(default_route("tun0 00000000 01020304 0003 0 0 3 00000080",false).is_none());
    for a in ["10.0.0.1:21116","198.18.1.2:21116","[fc00::1]:21116","1.2.3.4:22"] {
        assert!(!eligible_addr(a.parse().unwrap()));
    }
}
