//! Select only an operational hardware interface with a default route.
//! No route updates, adapter names or persistent interface identifiers.
use hbb_common::config::{self,Config};
pub(super) fn allowed() -> bool {
    cfg!(windows) && !crate::is_udp_disabled() && !config::use_ws() && !Config::is_proxy()
        && Config::get_option(base::config::keys::OPTION_ENABLE_PHYSICAL_DIRECT) != "N"
}

#[cfg(any(windows,test))]
fn eligible(kind:u32, flags:u8, up:bool, prefix:u8)->bool {
    matches!(kind,6|71) && flags & 1 != 0 && up && prefix==0
}

#[cfg(windows)]
pub(super) fn bind(udp:&hbb_common::tokio::net::UdpSocket,v6:bool)->bool {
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
        if index==0 || !allowed(){return false}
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
