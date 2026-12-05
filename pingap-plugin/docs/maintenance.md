# maintenance

Answers every request of a location with the notice that the site is down for
maintenance, and lets through the people who are doing the maintenance.

A [`mock`](mock.md) plugin can answer `503` for everyone - those people
included, who then cannot look at the site they are working on.

- **Step:** `request` (fixed)
- **Registered as:** `maintenance`

## Configuration

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `category` | string | — | Must be `maintenance`. |
| `enabled` | bool | `true` | `false` turns the plugin off without taking it out of the location: the page and the lists stay in the configuration for the next time. |
| `status` | int | `503` | Status of the notice, `400` to `599`. |
| `retry_after` | duration | — | Sent as `Retry-After`, in seconds (`30m` is `1800`). |
| `message` | string | `Service is under maintenance` | Body of the notice, as `text/plain`. |
| `html` | string | — | Body of the notice, as `text/html`. Set this or `message`, not both. |
| `allow_ip_list` | string[] | — | IPs and CIDR ranges that are let through. An entry that is neither fails configuration validation. |
| `allow_header` | string | — | `Name: value`: a request with this header and this value is let through. |

## Example

```toml
[plugins.maintenance]
category = "maintenance"
retry_after = "30m"
html = "<h1>Back at 03:00 UTC</h1><p>We are upgrading the database.</p>"
allow_ip_list = ["10.0.0.0/8", "203.0.113.7"]
allow_header = "X-Maintenance-Pass: 7c2f0e5a"

[locations.app]
upstream = "app"
plugins = ["maintenance", "auth"]
```

Everyone else:

```
HTTP/1.1 503 Service Unavailable
Retry-After: 1800
Content-Type: text/html; charset=utf-8
Cache-Control: private, no-store
```

## Behaviour

| Request | Result |
| --- | --- |
| `enabled = false` | Passes, as if the plugin were not listed |
| Carries the `allow_header` with its value | Passes |
| Client address is in `allow_ip_list` | Passes |
| Anything else | `status` with the notice |

## Client IP resolution

`allow_ip_list` is compared against `pingap_core::get_client_ip`, the same
address every other IP rule of the proxy keys on:

- With `basic.trusted_proxies` configured, the forwarded headers
  (`X-Forwarded-For` / `X-Real-IP`) are honoured only when the direct peer is one
  of those proxies; every other connection resolves to its own peer address.
- Without that list, forwarded headers are honoured only for a loopback or
  private-range peer — the usual same-host or private-network load balancer. A
  client arriving directly from a public address controls its own forwarded
  headers, so it is always taken by its peer address.

In PingWAF, a site with per-site proxy trust enabled resolves the address with
that policy first (including a custom trusted header); the resolved value is
stored in `ctx.conn.client_ip`, and `allow_ip_list` compares against it. The
global `basic.trusted_proxies` resolution above only applies when the site has
no per-site policy.

An `X-Forwarded-For` from anyone else is what the request claims and is not
looked at.

```toml
[basic]
trusted_proxies = ["10.0.0.0/8"]
```

## Usage notes

- List it first among the plugins of a location, so that a request that is
  turned away costs nothing of what follows.
- `allow_header` is a shared secret: the value is what lets a request through,
  and it is compared in constant time. A name without a value is a configuration
  error. Use it for the checks of a deployment pipeline, or with a browser
  extension that adds the header.
- The notice is marked `no-store`: kept by a cache, it would go on being served
  after the maintenance is over.
- Switching `enabled` is a change of the plugin and takes effect with the next
  reload, like any other.
- The plugin configuration is not written to the debug log, because
  `allow_header` is a secret.
