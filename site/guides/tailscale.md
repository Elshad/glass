---
path: /tailscale
title: Glass with Tailscale: a remote desktop on your own tailnet
label: Glass with Tailscale
description: Use Glass over Tailscale: your devices get in automatically, nothing else does, and the whole viewer comes from your own computer. Setup in four steps.
order: 3
---

# Glass with Tailscale

**Short answer:** if you already use [Tailscale](https://tailscale.com), Glass fits straight onto your tailnet. Open `https://<your-computer>.<your-tailnet>.ts.net` in any browser on a device signed in to the same Tailscale account, and you're in: no token, no link, no account at glassdesk.dev. Traffic stays on your tailnet, and the viewer page itself comes from your own computer rather than from glassdesk.dev.

It is the most private way to use Glass, and the one that involves the fewest websites, which some people find restful.

## Why use Glass over Tailscale

- **Your devices just get in.** Glass asks Tailscale who is connecting. A device signed in as the computer's owner is let in automatically; anyone else needs a link or the access token.
- **Nothing in the middle.** Traffic goes directly between your devices when it can, over Tailscale's encrypted WireGuard network. glassdesk.dev isn't involved at all, not even to introduce the two sides.
- **The fastest path.** On a tailnet Glass skips WebRTC and uses WebTransport (HTTP/3 over QUIC): video arrives as datagrams, decoded in hardware straight to the screen, with no jitter buffer. About 15–30 ms from capture to display.
- **More of Glass opens up.** The owner's console at `/admin/`, forwarded web ports (`/fwd/3000/`), AI agents reaching every computer on the tailnet, and setting Glass up on other machines over Tailscale SSH.

## Set it up

1. **Install Glass** on the computer: `curl -fsSL glassdesk.dev | sh` on a Mac or Linux, `irm glassdesk.dev | iex` in PowerShell on Windows.
2. **Turn on HTTPS Certificates** for your tailnet: one switch on the [DNS page](https://login.tailscale.com/admin/dns) of the Tailscale admin console. Browsers only allow the features Glass uses over HTTPS. The free plan is enough.
3. **Run `glass setup`** (or the Glass app on a Mac or Windows PC). It checks that Tailscale is installed and signed in, fetches a certificate for the computer's tailnet name, and starts Glass in the background.
4. **Open the address** on your iPad, phone or laptop, with Tailscale signed in to the same account: `https://<your-computer>.<your-tailnet>.ts.net`. Setup shows it with a QR code, and `glass status` prints it again.

Optional: in Safari or Chrome, tap **Share → Add to Home Screen** and Glass opens full screen with its own icon, so ⌘W and friends reach the computer instead of the browser.

On Linux, setup runs `tailscale serve` so the address works on port 443, and offers `sudo tailscale set --operator=$USER` so your user can fetch the certificate.

## Letting other people in

- **Someone on your tailnet:** name their Tailscale login in an access rule, and they connect as a guest with that rule's limits. `glass config tailnet-members on` lets every member of the tailnet in as a guest.
- **Someone who isn't:** `glass link` makes a one-time link that works from any network, over WebRTC and still end-to-end encrypted. `glass link --tailnet` makes one that only works for devices on your tailnet.
- **Rules by device:** `posture-tailnet-tags` admits only tailnet devices carrying one of the Tailscale tags you name.

## Tailscale and the other ways in

Tailscale is one way to reach your computer. The others need nothing on the device in your hand:

| | Tailscale | Your account (glassdesk.dev/computers) | One-time link |
|---|---|---|---|
| On the device you use | Tailscale, signed in | A passkey | Nothing |
| Who gets in | Your own tailnet devices | You, after your passkey | Whoever opens the link, once |
| Connection | WebTransport over your tailnet | WebRTC, direct, end-to-end encrypted | WebRTC, direct, end-to-end encrypted |
| Viewer page comes from | Your computer | glassdesk.dev | glassdesk.dev |
| Ports opened | None | None | None |

You can use all of them at once.

## Questions

### Is Tailscale required to use Glass?

No. Glass works from anywhere through your account at glassdesk.dev/computers or a one-time link from `glass link`. Tailscale is the option for people who already run a tailnet and want everything to stay on it.

### Does Glass work with the free Tailscale plan?

Yes. The free plan includes HTTPS certificates, which is all Glass needs from Tailscale.

### Why does Glass need HTTPS Certificates turned on?

Browsers only allow WebTransport and the other features Glass uses on secure (HTTPS) pages. Tailscale issues a certificate for your computer's `.ts.net` name, and Glass serves the viewer with it.

### Why is it stuck on "connecting…"?

Both devices must be signed in to Tailscale, and the address must use the computer's `.ts.net` name, not its IP address, because the certificate is issued for that name. If you turned on HTTPS Certificates after installing, run `glass setup` again to fetch one.

### Can AI agents use my computers over Tailscale?

Yes. `glass mcp` lists every computer on your tailnet running Glass, and agents accept commands only from the owner's devices. To reach an agent from outside the tailnet, `glass agents public on` publishes it with Tailscale Funnel, behind sign-in and approval.
