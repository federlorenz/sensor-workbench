"""A synthetic ODK form with media questions, its XForm (by pyxform), and a
Central-style CSV ZIP export with its media files under media/. Everything
is made up: the photos are drawn, the voice note is a tone."""
import csv, io, math, struct, sys, zipfile, subprocess, pathlib
import openpyxl
from PIL import Image, ImageDraw

out = pathlib.Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
survey = [
    ["type", "name", "label"],
    ["start", "start"], ["end", "end"],
    ["text", "site", "Site name"],
    ["image", "photo", "Photo of the site"],
    ["audio", "voice_note", "Voice note"],
    ["video", "clip", "Short video"],
    ["file", "document", "Consent form"],
    ["begin_repeat", "sample", "Sample"],
    ["text", "sample_id", "Sample ID"],
    ["image", "sample_photo", "Photo of the sample"],
    ["end_repeat", "sample"],
]
settings = [["form_id", "form_title", "version"], ["site_photos", "Site photos", "2026060101"]]
book = openpyxl.Workbook()
for name, rows in [("survey", survey), ("settings", settings)]:
    sheet = book.active if name == "survey" else book.create_sheet(name)
    sheet.title = name
    for row in rows:
        sheet.append(row)
xlsx = out / "site_photos.xlsx"
book.save(xlsx)
subprocess.run(["xls2xform", "--skip_validate", str(xlsx), str(out / "site_photos.xml")], check=True)

def image(color, text, kind):
    picture = Image.new("RGB", (64, 48), color)
    ImageDraw.Draw(picture).text((4, 18), text, fill="white")
    data = io.BytesIO()
    picture.save(data, kind)
    return data.getvalue()

def tone(seconds=0.5, rate=8000):
    samples = [int(8000 * math.sin(2 * math.pi * 440 * n / rate)) for n in range(int(seconds * rate))]
    pcm = struct.pack(f"<{len(samples)}h", *samples)
    return b"RIFF" + struct.pack("<I", 36 + len(pcm)) + b"WAVEfmt " + struct.pack(
        "<IHHIIHH", 16, 1, 1, rate, rate * 2, 2, 16) + b"data" + struct.pack("<I", len(pcm)) + pcm

media = {
    "1717000000001.jpg": image((40, 110, 60), "site A", "JPEG"),
    "1717000000002.png": image((150, 60, 40), "sample A1", "PNG"),
    "1717000000003.wav": tone(),
    "1717000000004.mp4": b"made-up video bytes",
    "1717000000005.txt": b"A made-up consent form.\n",
    "1717000000011.jpg": image((40, 60, 150), "site B", "JPEG"),
}

def table(headers, rows):
    text = io.StringIO()
    writer = csv.writer(text)
    writer.writerow(headers)
    writer.writerows(rows)
    return text.getvalue()

system = ["meta-instanceID", "KEY", "SubmitterID", "SubmitterName", "AttachmentsPresent",
          "AttachmentsExpected", "Status", "ReviewState", "DeviceID", "Edits", "FormVersion"]
main = ["SubmissionDate", "start", "end", "site", "photo", "voice_note", "clip", "document"] + system
rows = [
    ["2026-06-01T09:00:00.000Z", "2026-06-01T08:50:00.000+03:00", "2026-06-01T08:58:00.000+03:00",
     "Site A", "1717000000001.jpg", "1717000000003.wav", "1717000000004.mp4", "1717000000005.txt",
     "uuid:bbbb0001", "uuid:bbbb0001", "5", "Enumerator A", "5", "5", "", "", "collect:x1", "0", "2026060101"],
    ["2026-06-02T10:00:00.000Z", "2026-06-02T09:50:00.000+03:00", "2026-06-02T09:58:00.000+03:00",
     "Site B", "1717000000011.jpg", "", "", "",
     "uuid:bbbb0002", "uuid:bbbb0002", "6", "Enumerator B", "1", "1", "", "", "collect:x2", "0", "2026060101"],
]
sample = [["sample_id", "sample_photo", "PARENT_KEY", "KEY"],
          ["A1", "1717000000002.png", "uuid:bbbb0001", "uuid:bbbb0001/sample[1]"]]
for with_media, name in [(True, "site_photos.zip"), (False, "site_photos_no_media.zip")]:
    with zipfile.ZipFile(out / name, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("site_photos.csv", table(main, rows))
        z.writestr("site_photos-sample.csv", table(sample[0], sample[1:]))
        if with_media:
            for file, data in media.items():
                z.writestr(f"media/{file}", data)
