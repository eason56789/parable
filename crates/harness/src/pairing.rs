//! 手机配对二维码。
//!
//! 电脑端启动后把一张二维码画在终端里，手机扫一下就填好连接地址与
//! token——省掉手打 IP 和那串 64 位十六进制。
//!
//! 二维码里的内容是一个自定义 scheme 的深链：
//!
//! ```text
//! parable://connect?host=100.64.1.2&port=7788&token=…&name=my-pc
//! ```
//!
//! 客户端扫到后按这个 scheme 解析出各字段。
//!
//! ## token 在二维码里，安全吗
//!
//! token 是这次启动的凭据，二维码里带它就等于「能拍到这张码的人就能连」。
//! 三层防护叠在一起：
//!
//! 1. 服务端的 `host_guard` 只放行白名单里的 Host，别的来源直接 403——
//!    拍到码但从别的机器连不上。
//! 2. token 默认每次启动随机生成（244 bit），用完即弃。
//! 3. `--qr` 建议配合固定 `--token` 使用时，用户自己知道这是长期凭据。
//!
//! 所以：**在公共场合别把带二维码的终端屏幕对着别人**。

use qrcode::render::unicode::Dense1x2;
use qrcode::{QrCode, render::unicode};

/// 挑一个手机够得着的地址。
///
/// 优先级：用户指定的地址 > Tailscale 的 100.x 网段 > 其它非回环 IPv4。
/// Tailscale 排第一是因为它只在你自己的 tailnet 内可达，暴露面比局域网小。
pub fn pairing_host(explicit: Option<&str>) -> Result<String, String> {
    if let Some(h) = explicit {
        let h = h.trim();
        if !h.is_empty() {
            return Ok(h.to_string());
        }
    }
    if let Some(ts) = tailscale_ipv4() {
        return Ok(ts);
    }
    if let Some(ip) = first_non_loopback_ipv4() {
        return Ok(ip);
    }
    Err(
        "cannot tell which address the phone should use — pass --qr-host <ip> explicitly"
            .to_string(),
    )
}

/// 从 Tailscale 的本地 CLI 读它的 IPv4。
fn tailscale_ipv4() -> Option<String> {
    let out = std::process::Command::new("tailscale")
        .args(["ip", "-4"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let ip = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()?
        .trim()
        .to_string();
    if ip.is_empty() {
        return None;
    }
    // Tailscale 节点地址总在 100.64.0.0/10（CGNAT 段）。
    let octets: Vec<&str> = ip.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let a: u32 = octets[0].parse().ok()?;
    let b: u32 = octets[1].parse().ok()?;
    if (100..=127).contains(&a) && (64..=191).contains(&b) {
        Some(ip)
    } else {
        None
    }
}

/// 本机第一个非回环 IPv4。
///
/// 绑定 0.0.0.0 再往外连一下：UDP connect 不发包，但会让 OS 选好出口网卡，
/// 此时 local_addr 就是同网段的手机真正能连到的地址。直接读 0.0.0.0 的
/// local_addr 只会得到 unspecified。
fn first_non_loopback_ipv4() -> Option<String> {
    let sock = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    sock.connect(("192.0.2.1", 9)).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    Some(ip.to_string())
}

/// 把深链渲染成 SVG（设置页里显示真正的二维码图片）。
pub fn render_svg(text: &str) -> Result<String, String> {
    use qrcode::render::svg;
    let code = QrCode::new(text.as_bytes()).map_err(|e| format!("cannot build QR code: {e}"))?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(264, 264)
        .dark_color(svg::Color("#1a1a1a"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build())
}

/// 一台机器的连接信息。
#[derive(Debug, Clone)]
pub struct PairingInfo {
    /// 手机要连的地址（Tailscale IP、局域网 IP，或 MagicDNS 名）。
    pub host: String,
    pub port: u16,
    pub token: String,
    /// 显示名，方便用户在手机上认���哪台机器。
    pub name: String,
}

impl PairingInfo {
    /// 拼出二维码里的深链。
    pub fn deep_link(&self) -> String {
        format!(
            "parable://connect?host={}&port={}&token={}&name={}",
            urlencode(&self.host),
            self.port,
            urlencode(&self.token),
            urlencode(&self.name),
        )
    }
}

/// 最小 URL 编码：只处理 query 值里会出现的字符。
///
/// token 是十六进制、host 是 IP 或 DNS 名，实际都不含特殊字符；但
/// `name` 是用户起的，可能有空格和中文，所以还是要编码。
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 把二维码画成终端里的字符块。
///
/// 用 Unicode 的半块字符（上/下半格）把两个像素压成一个字符格，
/// 这样二维码是正方形而不是宽两倍——手机扫起来更容易。
pub fn render_terminal(text: &str) -> Result<String, String> {
    let code = QrCode::new(text.as_bytes()).map_err(|e| format!("cannot build QR code: {e}"))?;
    let rendered = code
        .render::<Dense1x2>()
        .quiet_zone(true)
        .module_dimensions(1, 1)
        .build();
    Ok(rendered)
}

/// 画二维码并加上说明文字。
pub fn render_pairing_block(info: &PairingInfo) -> Result<String, String> {
    let link = info.deep_link();
    let qr = render_terminal(&link)?;
    let mut out = String::new();
    out.push_str("  扫码连接手机\n");
    out.push_str(&qr);
    out.push_str(&format!(
        "\n  {}:{}  ·  扫上面的码，或手动输入这个地址：\n  {}\n",
        info.host, info.port, link
    ));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_link_carries_every_field() {
        let info = PairingInfo {
            host: "100.64.1.2".into(),
            port: 7788,
            token: "abc123".into(),
            name: "my pc".into(),
        };
        let link = info.deep_link();
        assert!(link.starts_with("parable://connect?"), "{link}");
        assert!(link.contains("host=100.64.1.2"), "{link}");
        assert!(link.contains("port=7788"), "{link}");
        assert!(link.contains("token=abc123"), "{link}");
        // The name has a space, so it must be encoded.
        assert!(link.contains("name=my%20pc"), "{link}");
    }

    #[test]
    fn deep_link_escapes_non_ascii_names() {
        let info = PairingInfo {
            host: "pc".into(),
            port: 1,
            token: "t".into(),
            name: "工作机".into(),
        };
        let link = info.deep_link();
        assert!(!link.contains('工'), "non-ascii must be percent-encoded: {link}");
        assert!(link.contains("%E5%B7%A5"), "{link}");
    }

    #[test]
    fn qr_renders_to_a_block_of_characters() {
        let out = render_terminal("parable://connect?host=1.2.3.4&port=7788&token=x")
            .expect("qr must render");
        assert!(out.lines().count() > 10, "expected a square-ish block");
        // The dense renderer uses half-block characters, so the output must
        // contain them — a plain ASCII renderer would not.
        assert!(
            out.chars().any(|c| c == '\u{2580}' || c == '\u{2584}' || c == '\u{2588}'),
            "expected Unicode half blocks"
        );
    }

    #[test]
    fn pairing_block_includes_the_link_as_text() {
        let info = PairingInfo {
            host: "10.0.0.5".into(),
            port: 80,
            token: "tok".into(),
            name: "pc".into(),
        };
        let block = render_pairing_block(&info).expect("block");
        assert!(block.contains("parable://connect?"), "{block}");
    }
}
