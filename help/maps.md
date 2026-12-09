# Maps

A **Map** plot draws readings where they were taken: monitors at their sites, or the route of a personal monitor, coloured by what they measured. Choose **Map** as the plot type under **General**.

![The demo's walk as a track around a park, coloured by PM2.5: low on the paths inside the park, rising to about 25 µg/m³ along its eastern edge beside a busy road.](walk-map.png)

[[demo: Help: Walk map]]

The demo includes a walk around a park with a portable monitor that logs its GPS position with each PM2.5 reading, every 15 seconds. Its map view draws the walk as a track coloured by PM2.5, with a scale bar and a north arrow.

## Positions

A map needs each reading's longitude and latitude in decimal degrees, as numeric columns:

- **GPS loggers** record them with each reading, such as the UPAS's `GPSlat` and `GPSlon` or the LCM's `latitude` and `longitude`.
- **Fixed monitors** take their site's position from a table: **Join table** a CSV of sites or households with their `latitude` and `longitude` (see **Joining and matching data**), or add them as source metadata on **Sources**.

Readings without a usable position are left out: missing, outside ±180° and ±90°, or exactly 0, 0, which GPS loggers write before they have a fix.

## Setting up a map

- **Longitude (X axis)** and **Latitude (Y axis)**: the position columns.
- **Colour by**: a numeric column, such as PM2.5, that colours each mark through a colour map, with a colour bar in place of the legend. Left at **None**, each group under **Grouping** takes its own colour and legend entry.

**Components → Marks** chooses what to draw:

- **Points**: a point for each reading. Where points overlap, the highest values are drawn on top, so hot spots show.
- **Tracks**: each source's readings joined in time order, as a route walked or driven. A gap of more than five times the track's usual interval breaks the line, so a monitor switched off in one place is not joined to where it came back on.
- **Grid**: square cells of a **Cell size** in metres (about 40 cells across the map when left empty), each coloured by the **Cell statistic** of the readings within it, or by how many readings it holds without a colour column. A grid shows where exposure was high over many passes, without thousands of overlapping points.

With a colour column or a grid, **Colour from** and **Colour to** fix the colour bar's range (values beyond take the end colours), and **Style → Heatmap cells** chooses the colour map: Viridis, Magma, Cividis, Greys or Coolwarm.

## How the marks look

**Style → Series**, as for other plots, sets:

- for points: the **Marker**, **Marker size** and **Opacity**, as on a scatter plot;
- for tracks: the line **Width**, dash and **Opacity**;
- for grid cells: their **Opacity**.

**All series** sets every series at once; **Each series** sets one group's colour and legend name.

## Proportions, limits and scale

A map keeps its true proportions: a degree of longitude is drawn cos(latitude) times as long as a degree of latitude, so distances and shapes are right across a city or a region.

- Under **Axes**, typed limits in degrees choose the area to show. It shows in full and centred, and one side widens to fill the plot, as the map keeps its proportions.
- **Components → Scale bar and north arrow** (on by default) adds a scale bar of a round length, such as 500 m or 2 km, at the bottom left, and an arrow pointing north at the top right.
- Gridlines are lines of longitude and latitude.

## Overlays

**Components → Overlays → Add GeoJSON…** draws shapes from a GeoJSON file beneath the readings: a study area's boundary, roads, rivers, or the sites themselves. Each overlay has:

- a colour, for its lines, outlines and points;
- **Fill**, for polygons, translucently;
- **Label points by**, one of the points' properties, such as their name (chosen for you if they have one);
- **Fit map to it**, to widen the map to show the whole overlay;
- **Remove**.

GeoJSON is in longitude and latitude (WGS 84). A file in another coordinate system, such as a national grid in metres, is refused: reproject it first, for example with QGIS or ogr2ogr. Files of more than 250,000 vertices are refused too: simplify them first, for example with mapshaper.

## Background images

**Components → Background image → Add image…** places an image beneath the gridlines, overlays and readings: a basemap, an aerial photo or a site plan.

- A **GeoTIFF** places itself.
- A **PNG, JPEG or TIFF** is placed by a world file beside it (`.pgw`, `.jgw`, `.tfw` or `.wld`), as QGIS writes when you export a map as an image (**Project → Import/Export → Export Map to Image…**, with **Append georeference information**).
- Otherwise, type its **West**, **East**, **South** and **North** edges in degrees.

Images in longitude and latitude (WGS 84) or in Web Mercator (EPSG:3857, as web maps use) are both placed correctly; rotated images and other coordinate systems are refused with the reason.

- **Opacity** fades the image, so the readings stand out.
- **Fit map to it** widens the map to show the whole image.
- **Credit** writes the image's source at the bottom right of the map, as most maps' terms ask, such as © OpenStreetMap contributors.

The image is kept in the view, at most 4096 pixels a side, so a saved view draws the same after the file moves or on another computer.

## Fetching a web map

**Components → Background image → Web map** fetches a street map for you instead. **Fetch map for the area shown** downloads the map for exactly the area the plot shows, once, when you click it, and puts it in as the background with its credit. Press **Apply** to keep it. Choose the source first:

- **OpenStreetMap**: its standard map, credited © OpenStreetMap contributors. Its servers are run by volunteers, so a fetch takes at most 36 tiles, one at a time: fetch only the maps you need.
- **Custom tile address**: a tile service you have a key for, or your institution's tile server, as an address with `{z}`, `{x}` and `{y}` where the zoom level, column and row go, such as `https://tiles.example.org/{z}/{x}/{y}.png?key=…`, with the credit its terms ask for. The address is kept in this computer's settings, not in datasets, so a key in it is not shared with the data.

Show the map first: the area it shows is what is fetched. To fetch a wider area, widen the map first, with axis limits or **Fit map to it** on an overlay.

> Fetching sends the map's edges, not your readings, to the tile server, which tells it roughly where your readings were taken: check this suits your study's data protection before fetching for household locations. It is the only time the app goes online. Once fetched, the map is kept in the view and works offline.

## Trying it

Open the demo's map view with the button at the top of this page, then try **Points** to see each reading, or **Grid** to average them into cells; draw an overlay or fetch a web map behind the track (see above) to show where it went.
