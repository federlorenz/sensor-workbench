"""Synthetic ODK fixtures: an XLSForm with the features of a real form,
its XForm (by pyxform), and a Central-style CSV ZIP export."""
import csv, io, sys, zipfile, subprocess, pathlib
import openpyxl

out = pathlib.Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
EN, FR = "label::English (en)", "label::Français (fr)"
survey = [
    ["type", "name", EN, FR, "required", "relevant", "repeat_count"],
    ["start", "start"], ["end", "end"], ["today", "today"], ["deviceid", "deviceid"],
    ["datetime", "visit_time", "When did the visit happen?", "Quand la visite a-t-elle eu lieu ?", "yes"],
    ["select_one visit", "visit_type", "What is this visit for?", "À quoi sert cette visite ?", "yes"],
    ["begin_group", "deploy", "Deployment", "Déploiement", "", "${visit_type}=1"],
    ["note", "deploy_note", "Record each sampler you deploy.", "Notez chaque échantillonneur."],
    ["integer", "deploy_count", "How many samplers?", "Combien d'échantillonneurs ?", "yes"],
    ["begin_repeat", "sampler", "Sampler", "Échantillonneur", "", "", "${deploy_count}"],
    ["text", "sampler_id", "Sampler ID", "Identifiant", "yes"],
    ["barcode", "cartridge", "Scan the cartridge", "Scannez la cartouche"],
    ["note", "sampler_note", "Place the sampler on the stand.", "Placez l'échantillonneur."],
    ["select_multiple checks", "sampler_checks", "Checks done", "Vérifications faites"],
    ["geopoint", "location", "Where is it?", "Où est-il ?"],
    ["begin_repeat", "reading", "Reading", "Mesure"],
    ["decimal", "flow", "Flow rate (L/min)", "Débit (L/min)"],
    ["time", "read_time", "Time of reading", "Heure de la mesure"],
    ["end_repeat", "reading"],
    ["end_repeat", "sampler"],
    ["end_group", "deploy"],
    ["begin_group", "collect", "Collection", "Collecte", "", "${visit_type}=2"],
    ["integer", "collect_count", "How many samplers?", "Combien ?", "yes"],
    ["begin_repeat", "collected", "Collected sampler", "Échantillonneur collecté", "", "", "${collect_count}"],
    ["barcode", "collected_cartridge", "Scan the cartridge", "Scannez la cartouche"],
    ["text", "collect_notes", "Notes", "Notes"],
    ["end_repeat", "collected"],
    ["end_group", "collect"],
    ["date", "next_visit", "Next visit", "Prochaine visite"],
    ["text", "comments", "Any comments?", "Des commentaires ?"],
]
choices = [
    ["list_name", "name", EN, FR],
    ["visit", "1", "Deployment", "Déploiement"],
    ["visit", "2", "Collection", "Collecte"],
    ["visit", "3", "Setup", "Préparation"],
    ["checks", "battery", "Battery checked", "Batterie vérifiée"],
    ["checks", "seal", "Seal intact", "Joint intact"],
    ["checks", "clean", "Inlet cleaned", "Entrée nettoyée"],
]
settings = [["form_title", "form_id", "version", "default_language"],
            ["Sample tracking", "sample_tracking", "2026010101", "English (en)"]]
wb = openpyxl.Workbook()
for title, rows in [("survey", survey), ("choices", choices), ("settings", settings)]:
    ws = wb.active if title == "survey" else wb.create_sheet(title)
    ws.title = title
    for row in rows:
        ws.append(row)
xlsx = out / "sample_tracking.xlsx"
wb.save(xlsx)
subprocess.run(["xls2xform", "--skip_validate", str(xlsx), str(out / "sample_tracking.xml")], check=True)

# A Central CSV export: main table and one file per repeat, group paths kept.
def table(headers, rows):
    buffer = io.StringIO()
    writer = csv.writer(buffer, lineterminator="\n")
    writer.writerow(headers)
    writer.writerows(rows)
    return buffer.getvalue()

system = ["meta-instanceID", "KEY", "SubmitterID", "SubmitterName", "AttachmentsPresent",
          "AttachmentsExpected", "Status", "ReviewState", "DeviceID", "Edits", "FormVersion"]
main_headers = ["SubmissionDate", "start", "end", "today", "deviceid", "visit_time", "visit_type",
                "deploy-deploy_note", "deploy-deploy_count", "deploy-sampler_count",
                "collect-collect_count", "collect-collected_count", "next_visit", "comments"] + system
subs = [
    # key, submitted, start, visit time, visit, deploy count, collect count, next visit, comment, submitter
    ("uuid:aaaa0001", "2026-03-02T08:10:05.100Z", "2026-03-02T10:55:00.000+03:00", "2026-03-02T11:00:00.000+03:00", "1", "2", "", "2026-03-09", "", ("11", "Enumerator A")),
    ("uuid:aaaa0002", "2026-03-04T09:20:00.000Z", "2026-03-04T12:15:00.000+03:00", "2026-03-04T12:00:00.000+03:00", "3", "", "", "", "Stand moved, see photo", ("11", "Enumerator A")),
    ("uuid:aaaa0003", "2026-03-09T14:02:30.500Z", "2026-03-09T16:45:12.000+03:00", "2024-09-19T13:40:00.000+03:00", "2", "", "2", "", "Device clock was wrong", ("12", "Enumerator B")),
]
main_rows = []
for key, submitted, start, visit_time, visit, deploy, collect, nxt, comment, (sid, sname) in subs:
    main_rows.append([submitted, start, start.replace("T1", "T1").replace(":00.000", ":30.000"), start[:10],
                      "collect:device1", visit_time, visit, "", deploy, deploy, collect, collect, nxt, comment,
                      key, key, sid, sname, "0", "0", "", "", "collect:device1", "0", "2026010101"])
sampler_headers = ["sampler_id", "cartridge", "sampler_note", "sampler_checks", "location-Latitude",
                   "location-Longitude", "location-Altitude", "location-Accuracy", "PARENT_KEY", "KEY"]
sampler_rows = [
    ["000123", "8E3", "", "battery seal", "-1.2921", "36.8219", "1795.2", "4.5", "uuid:aaaa0001", "uuid:aaaa0001/deploy/sampler[1]"],
    ["222282987", "86X", "", "clean", "", "", "", "", "uuid:aaaa0001", "uuid:aaaa0001/deploy/sampler[2]"],
]
reading_headers = ["flow", "read_time", "PARENT_KEY", "KEY"]
reading_rows = [
    ["2.01", "11:05:00.000+03:00", "uuid:aaaa0001/deploy/sampler[1]", "uuid:aaaa0001/deploy/sampler[1]/reading[1]"],
    ["1.98", "11:35:00.000+03:00", "uuid:aaaa0001/deploy/sampler[1]", "uuid:aaaa0001/deploy/sampler[1]/reading[2]"],
    ["2.10", "11:10:00.000+03:00", "uuid:aaaa0001/deploy/sampler[2]", "uuid:aaaa0001/deploy/sampler[2]/reading[1]"],
]
collected_headers = ["collected_cartridge", "collect_notes", "PARENT_KEY", "KEY"]
collected_rows = [
    ["8E3", "", "uuid:aaaa0003", "uuid:aaaa0003/collect/collected[1]"],
    ["86X", "1 punctured hole", "uuid:aaaa0003", "uuid:aaaa0003/collect/collected[2]"],
]
with zipfile.ZipFile(out / "sample_tracking.zip", "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("sample_tracking.csv", table(main_headers, main_rows))
    z.writestr("sample_tracking-sampler.csv", table(sampler_headers, sampler_rows))
    z.writestr("sample_tracking-reading.csv", table(reading_headers, reading_rows))
    z.writestr("sample_tracking-collected.csv", table(collected_headers, collected_rows))
print("written", sorted(p.name for p in out.iterdir()))
