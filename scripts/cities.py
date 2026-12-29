#!/usr/bin/env python3
"""Writes src/calendar/cities.txt, the cities a time conversion knows besides
those of the timezone database, from two files of GeoNames (CC BY 4.0), in
cities15000.zip and alternateNamesV2.zip at
https://download.geonames.org/export/dump/:

    scripts/cities.py cities15000.txt alternateNamesV2.txt > src/calendar/cities.txt

A line holds a zone and its cities: `Europe/Berlin|cologne|dresden|`. Of
cities sharing a name the largest has it; another spelling of a city only
counts when no city has it as its name.
"""

import sys
import unicodedata

# Cities smaller than this are left out, but for capitals.
POPULATION = 50_000
# The languages whose names for a city are known too: `cologne`, `wien`.
LANGUAGES = {"en", "de", "fr", "es", "it", "sr", "hr", "bs"}

NICKNAMES = {
    "America/New_York": ["ny", "nyc", "dc", "philly"],
    "America/Chicago": ["nola"],
    "America/Los_Angeles": ["la", "sf", "vegas"],
    "Asia/Hong_Kong": ["hk"],
    "Asia/Kuala_Lumpur": ["kl"],
}
# A town in Japan, but `0 to date` means something else.
NOT_CITIES = {"date"}


def key(name):
    """As `city_key` in datetime.rs reads what is typed."""
    name = name.lower().replace("-", " ").replace("_", " ")
    words = "".join(c for c in name if c not in ".'’").split()
    return " ".join("st" if word == "saint" else word for word in words)


def plain(name):
    """Without accents: `niš` as `nis`, `köln` as `koln`."""
    letters = unicodedata.normalize("NFD", name)
    letters = "".join(c for c in letters if not unicodedata.combining(c))
    return letters.translate(str.maketrans("đøłı", "doli")).replace("ß", "ss")


def main(cities, alternates):
    found = {}  # name: ((0 nickname, 1 main name, 2 other name; -population), zone)

    def add(name, rank, zone):
        for name in (key(name), key(plain(name.lower()))):
            if name and "|" not in name and name not in NOT_CITIES:
                found[name] = min(found.get(name, (rank, zone)), (rank, zone))

    for zone, names in NICKNAMES.items():
        for name in names:
            add(name, (0, 0), zone)
    known = {}
    with open(cities, encoding="utf-8") as file:
        for line in file:
            row = line.rstrip("\n").split("\t")
            kind, population, zone = row[7], int(row[14]), row[17]
            if population >= POPULATION or kind == "PPLC":
                known[row[0]] = (population, zone)
                add(row[1], (1, -population), zone)
                add(row[2], (1, -population), zone)
    with open(alternates, encoding="utf-8") as file:
        for line in file:
            _, city, language, name = line.split("\t")[:4]
            # Shorter ones are mostly codes, and `ist` must stay unknown.
            latin = plain(name.lower()).replace("’", "").isascii()
            if city in known and language in LANGUAGES and latin and len(name) >= 4:
                population, zone = known[city]
                add(name, (2, -population), zone)

    zones = {}
    for name, (_, zone) in found.items():
        zones.setdefault(zone, []).append(name)
    for zone in sorted(zones):
        print(f"{zone}|{'|'.join(sorted(zones[zone]))}|")


main(*sys.argv[1:])
