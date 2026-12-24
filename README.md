# PlaneWatch for Kindle

PlaneWatch is a native Rust aircraft dashboard for jailbroken Kindle e-ink
readers. It shows a monochrome OpenStreetMap map, nearby aircraft, callsigns,
distance, altitude, speed, and available route information. The Kindle 4
non-touch build runs at 600 × 800 using FBInk scaling; the Paperwhite 2 build
renders at 758 × 1024.

![PlaneWatch dashboard preview with synthetic aircraft data](preview.png)

The preview uses synthetic aircraft around a public example location.

## Prerequisites and risks

- A jailbroken Kindle with KUAL, Wi-Fi, and FBInk installed separately at
  `/mnt/us/libkh/bin/fbink`.
- Rust, `just`, and `arm-linux-musleabihf-gcc` for Kindle builds.

This is experimental software. Automatic refresh and background behaviour
require further on-device verification; retain the KUAL stop action.

## Configuration

### Location and configuration file

Copy the example configuration and edit `config.local.json`:

```sh
cp config.example.json config.local.json
```

Set the location and, if available, your adsb.lol API key in that file:

```json
{
  "version": 1,
  "name": "Home",
  "latitude": 53.0793,
  "longitude": 8.8017,
  "query_radius_km": 15,
  "api_key": "your-api-key",
  "refresh_seconds": 180,
  "pause_start": "23:00",
  "pause_end": "07:00"
}
```

`config.local.json` is ignored by Git. Keep private configuration and backups
out of the repository.

### API key

The adsb.lol API key is optional and, when set, is sent in the `x-api-key`
header. See [refresh and rate limits](#refresh-and-rate-limits) before enabling
automatic use.

### Search radius

Set `query_radius_km` to the desired radius in kilometres (default: 15).
PlaneWatch converts it to the units required by the API. The map zoom is
chosen to fit the full configured radius, with
some extra area visible because the map is rectangular and tile zoom levels
are discrete. Large radii show less map detail.

### Automatic refresh

On Kindle, opening the dashboard starts automatic refresh. `refresh_seconds`
defaults to 180 seconds. Without an API key it must be at least 180; with a
key the minimum is 120. Restart the dashboard after editing its configuration.
ADS-B position queries are metered; see [refresh and rate limits](#refresh-and-rate-limits)
for quota details.

Between API requests, the display is redrawn approximately every 10 seconds
when aircraft have a usable recent position, speed, and track. Positions are
extrapolated along the last reported direction at the last reported ground
speed, using the cached map; these redraws make no network requests. They are
labelled **Positionen geschätzt**, while **Datenstand** remains the time of the
last real position fetch. Extrapolation is capped at two minutes from the
reported position's age, then stops and is marked **Positionen veraltet**.
Aircraft without sufficient data remain at their last reported position.
Actual flights can turn or change speed, so estimates may be inaccurate.
Frequent e-ink updates may increase battery use and ghosting.

### Overnight pause

`pause_start` and `pause_end` default to 23:00 and 07:00 in the device's local
time. No new refresh is started during this interval. Set the two times equal
to disable the pause.

## Install / launch

Use `just kindle-build` for the Paperwhite 2 or `just kindle4-build` for the
Kindle 4. Copy the appropriate binary as `extensions/PlaneWatch/planewatch`,
and the files in `kindle-extension/` into that directory. Copy your private
configuration to `documents/planewatch.json` on the Kindle. For Kindle 4,
create an empty `kindle4` file in the extension directory to enable scaling.
The binaries are in `target/armv7-unknown-linux-musleabihf/release/planewatch`
and `target/armv7-unknown-linux-musleabi/release/planewatch`, respectively.
Keep existing configuration and cooldown files when updating.

For development, `just preview` renders synthetic data to `preview.png`;
`just live` renders one live snapshot using `config.local.json`. Both fetch
map tiles over the network. `cargo test` runs the local tests.

Eject the Kindle and select **PlaneWatch → Flugzeugkarte öffnen** in KUAL.

## Exit and recovery

Use **PlaneWatch → Flugradar stoppen** in KUAL to stop automatic refresh. The
dashboard and Kindle interface share the framebuffer; the system may redraw
over it.

While PlaneWatch runs, its supervisor attempts to keep the screen awake using
the Kindle power service. It first saves the previous screensaver setting in
`/tmp/planewatch-sleep-before` and restores it when stopped. If recovery is
needed, use **PlaneWatch → Ruhezustand wiederherstellen** in KUAL. If the
setting cannot be read, it is left unchanged; check `planewatch.log` for
errors. The saved setting does not survive a reboot. The overnight pause stops
network refreshes but does not stop the app or re-enable the screensaver.
This behaviour still needs verification on the Kindle 4. Avoid running other
apps that manage the screensaver setting at the same time.

## Refresh and rate limits

ADS-B position queries are metered. Without an API key, adsb.lol documents a
limit of **500 requests per day per IP**. The minimum keyless refresh interval
is 180 seconds, or at most 480 scheduled position queries over 24 hours (about
340 with the default overnight pause). This is not a guarantee of staying
under quota: other applications on the same IP, manual launches, or restarts
also consume requests. Increase the interval if necessary.

On HTTP 429, PlaneWatch stops adsb.lol requests until the `Retry-After` delay
has elapsed. It saves the deadline beside the configuration, so stopping or
restarting the app does not bypass the cooldown. If the header is missing or
invalid, it waits at least 24 hours. If it cannot save the deadline, automatic
refresh stops; correct the storage problem before restarting. The last image
remains on screen and the failure is recorded in `planewatch.log`.

## Data and limitations

Aircraft positions and routes can be missing or inaccurate. Callsign routes
are standing data, not a confirmed live itinerary. Map labels can be omitted
when aircraft are close together. This is not a safety-critical application.
Aircraft type names and icon categories use a bundled database snapshot;
unknown codes remain visible as codes.
When no route is available, the nearest-aircraft panel shows the service role
for recognized helicopters, or “Keine Daten” for the route. Service labels
are assigned only to helicopters with recognized callsign prefixes: PPH/PHH
for police, CHX/DRF/ADAC for rescue, and GAF for military. These labels depend
on ADS-B callsign data and are not independently verified; other aircraft are
not classified from their model alone.
No historical flight trail is fetched or displayed.

A fast aircraft can cross a small search area between refreshes and never
appear on the dashboard. For example, an aircraft travelling at 900 km/h takes
only two minutes to cross the full diameter of a 15 km radius, and less time if
it passes away from the centre. The default 180-second refresh can therefore
miss it entirely. Increasing the radius provides a larger detection area;
shortening the interval can reduce the gap but consumes the API quota faster
and remains subject to the configured minimum and provider limits.

Map tiles are provided by the
[FOSSGIS OpenStreetMap tile service](https://www.openstreetmap.de/karte/).
Network access is required to fetch map tiles and live aircraft data.

## Licences and attribution

- Aircraft data: [adsb.lol](https://www.adsb.lol/docs/open-data/api),
  available under the Open Database License (ODbL).
- Map data: [© OpenStreetMap contributors (ODbL)](https://www.openstreetmap.org/copyright).
- Map tiles: [FOSSGIS OpenStreetMap tile service](https://www.openstreetmap.de/karte/);
  use is subject to the provider's terms.

PlaneWatch's original source code and documentation are licensed under the
[MIT License](LICENSE). Third-party assets are **not** covered by that licence:

- The bundled Inter font is licensed under the SIL Open Font License; see
  [`assets/Inter-OFL.txt`](assets/Inter-OFL.txt).
- The bundled aircraft types contain information from the
  [Mictronics Aircraft Database](https://github.com/Mictronics/aircraft-database),
  made available under the [ODC Attribution License](https://opendatacommons.org/licenses/by/1-0/);
  see [`assets/aircraft-types-NOTICE.md`](assets/aircraft-types-NOTICE.md)
  and [`assets/aircraft-types-LICENSE.txt`](assets/aircraft-types-LICENSE.txt).
- The location pin is [Maps and Flags](https://www.flaticon.com/free-icon/maps-and-flags_447031)
  by Freepik on Flaticon.
- The airliner is [Plane](https://www.flaticon.com/free-icon/plane_8885364)
  on Flaticon.
- The other aircraft silhouette is [Airplane](https://www.flaticon.com/free-icon/airplane_7118033)
  by icon_small on Flaticon.
- The helicopter is [Military helicopter bottom view](https://www.flaticon.com/free-icon/military-helicopter-bottom-view_27279)
  on Flaticon.

The Flaticon assets are subject to their own licence and attribution terms;
see each linked icon page and the [Flaticon attribution guidance](https://support.flaticon.com/s/article/Attribution-How-when-and-where-FI?language=en_US).
The author names for the airliner and helicopter could not be verified from the
accessible source pages and must be checked before redistribution. The icons
are embedded in the executable, and the plane assets were rotated for use here.
