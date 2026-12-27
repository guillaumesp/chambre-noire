-- Catalogue made by version 0.1.0 (schema 4), as it left it. Never to be edited: new versions get a file of their own.
-- @DIR@ and @KEY@: folder of the photos with its separator, and the same as an identity; @JDIR@, @JKEY@: within JSON.

PRAGMA foreign_keys = OFF;
BEGIN;
CREATE TABLE changes(
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    entry INTEGER NOT NULL REFERENCES journal(id),
    tbl TEXT NOT NULL,
    key INTEGER NOT NULL,
    op TEXT NOT NULL,
    col TEXT,
    old,
    new);
INSERT INTO "changes" VALUES(1,1,'photos',1,'I',NULL,NULL,'{"id":1,"path":"@JDIR@DSC0.ARW","path_key":"@JKEY@dsc0.arw","name":"DSC0.ARW","taken":"2025-06-01 10:00:00","camera":"Sony ILCE-7M4","lens":"FE 35mm F1.4 GM","iso":400,"focal":35.0,"aperture":2.8,"shutter":0.00125,"added":1798368910706,"rating":0,"flag":"none","label":"none","keywords":"[]"}');
INSERT INTO "changes" VALUES(2,1,'photos',2,'I',NULL,NULL,'{"id":2,"path":"@JDIR@DSC1.ARW","path_key":"@JKEY@dsc1.arw","name":"DSC1.ARW","taken":"2025-06-02 10:00:00","camera":"Sony ILCE-7M4","lens":"FE 35mm F1.4 GM","iso":400,"focal":35.0,"aperture":2.8,"shutter":0.00125,"added":1798368910707,"rating":0,"flag":"none","label":"none","keywords":"[]"}');
INSERT INTO "changes" VALUES(3,1,'photos',3,'I',NULL,NULL,'{"id":3,"path":"@JDIR@DSC2.ARW","path_key":"@JKEY@dsc2.arw","name":"DSC2.ARW","taken":"2025-06-03 10:00:00","camera":"Sony ILCE-7M4","lens":"FE 35mm F1.4 GM","iso":400,"focal":35.0,"aperture":2.8,"shutter":0.00125,"added":1798368910707,"rating":0,"flag":"none","label":"none","keywords":"[]"}');
INSERT INTO "changes" VALUES(4,1,'photos',4,'I',NULL,NULL,'{"id":4,"path":"@JDIR@DSC3.ARW","path_key":"@JKEY@dsc3.arw","name":"DSC3.ARW","taken":"2025-06-04 10:00:00","camera":"Sony ILCE-7M4","lens":"FE 35mm F1.4 GM","iso":400,"focal":35.0,"aperture":2.8,"shutter":0.00125,"added":1798368910707,"rating":0,"flag":"none","label":"none","keywords":"[]"}');
INSERT INTO "changes" VALUES(5,1,'photos',5,'I',NULL,NULL,'{"id":5,"path":"@JDIR@DSC4.dng","path_key":"@JKEY@dsc4.dng","name":"DSC4.dng","taken":"2025-06-05 10:00:00","camera":"Test Camera","lens":"FE 35mm F1.4 GM","iso":400,"focal":35.0,"aperture":2.8,"shutter":0.00125,"added":1798368910707,"rating":0,"flag":"none","label":"none","keywords":"[]"}');
INSERT INTO "changes" VALUES(6,2,'photos',1,'U','flag','none','picked');
INSERT INTO "changes" VALUES(7,2,'photos',1,'U','keywords','[]','["mer","Été"]');
INSERT INTO "changes" VALUES(8,2,'photos',1,'U','rating',0,4);
INSERT INTO "changes" VALUES(9,2,'photos',1,'U','label','none','blue');
INSERT INTO "changes" VALUES(10,2,'photos',2,'U','flag','none','picked');
INSERT INTO "changes" VALUES(11,2,'photos',2,'U','keywords','[]','["mer","Été"]');
INSERT INTO "changes" VALUES(12,2,'photos',2,'U','rating',0,4);
INSERT INTO "changes" VALUES(13,2,'photos',2,'U','label','none','blue');
INSERT INTO "changes" VALUES(14,3,'photos',3,'U','rating',0,2);
INSERT INTO "changes" VALUES(15,4,'edits',1,'I',NULL,NULL,'{"id":1,"json":"{\"look\":\"Camera\",\"camera_profile\":null,\"lens\":{\"distortion\":true,\"vignetting\":true,\"chromatic\":true},\"geometry\":{\"turns\":0,\"angle\":0.0,\"crop\":[0.0,0.0,1.0,1.0]},\"noise_luma\":0.0,\"noise_color\":0.0,\"wb\":\"AsShot\",\"tone\":{\"exposure\":0.7,\"contrast\":0.0,\"highlights\":0.0,\"shadows\":0.0,\"whites\":0.0,\"blacks\":0.0,\"texture\":0.0,\"clarity\":0.0,\"saturation\":0.0},\"vibrance\":0.0,\"sharpen\":0.0,\"curves\":{\"rgb\":[[0.0,0.0],[1.0,1.0]],\"r\":[[0.0,0.0],[1.0,1.0]],\"g\":[[0.0,0.0],[1.0,1.0]],\"b\":[[0.0,0.0],[1.0,1.0]]},\"bands\":[{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0}],\"grading\":[{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0}],\"masks\":[]}","automatic":0,"embedded":0,"edited":1,"at":1798368910715}');
INSERT INTO "changes" VALUES(16,5,'edits',2,'I',NULL,NULL,'{"id":2,"json":"{\"look\":\"Camera\",\"camera_profile\":null,\"lens\":{\"distortion\":true,\"vignetting\":true,\"chromatic\":true},\"geometry\":{\"turns\":0,\"angle\":0.0,\"crop\":[0.0,0.0,1.0,1.0]},\"noise_luma\":0.0,\"noise_color\":0.0,\"wb\":\"AsShot\",\"tone\":{\"exposure\":1.5,\"contrast\":0.0,\"highlights\":0.0,\"shadows\":0.0,\"whites\":0.0,\"blacks\":0.0,\"texture\":0.0,\"clarity\":0.0,\"saturation\":0.0},\"vibrance\":0.0,\"sharpen\":0.0,\"curves\":{\"rgb\":[[0.0,0.0],[1.0,1.0]],\"r\":[[0.0,0.0],[1.0,1.0]],\"g\":[[0.0,0.0],[1.0,1.0]],\"b\":[[0.0,0.0],[1.0,1.0]]},\"bands\":[{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0}],\"grading\":[{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0}],\"masks\":[]}","automatic":0,"embedded":0,"edited":1,"at":1798368910717}');
INSERT INTO "changes" VALUES(17,6,'nodes',1,'I',NULL,NULL,'{"id":1,"kind":"group","parent":null,"name":"Voyages","position":0}');
INSERT INTO "changes" VALUES(18,7,'nodes',2,'I',NULL,NULL,'{"id":2,"kind":"group","parent":1,"name":"Islande","position":0}');
INSERT INTO "changes" VALUES(19,8,'nodes',3,'I',NULL,NULL,'{"id":3,"kind":"group","parent":null,"name":"Vide","position":1}');
INSERT INTO "changes" VALUES(20,9,'nodes',4,'I',NULL,NULL,'{"id":4,"kind":"collection","parent":2,"name":"Plages","position":0}');
INSERT INTO "changes" VALUES(21,9,'collection_photos',1,'I',NULL,NULL,'{"id":1,"collection":4,"photo":4,"position":0}');
INSERT INTO "changes" VALUES(22,9,'collection_photos',2,'I',NULL,NULL,'{"id":2,"collection":4,"photo":1,"position":1}');
INSERT INTO "changes" VALUES(23,9,'collection_photos',3,'I',NULL,NULL,'{"id":3,"collection":4,"photo":2,"position":2}');
INSERT INTO "changes" VALUES(24,10,'nodes',5,'I',NULL,NULL,'{"id":5,"kind":"collection","parent":1,"name":"Meilleures","position":1}');
INSERT INTO "changes" VALUES(25,10,'collection_photos',4,'I',NULL,NULL,'{"id":4,"collection":5,"photo":2,"position":0}');
INSERT INTO "changes" VALUES(26,11,'nodes',6,'I',NULL,NULL,'{"id":6,"kind":"collection","parent":null,"name":"À trier","position":2}');
INSERT INTO "changes" VALUES(27,11,'collection_photos',5,'I',NULL,NULL,'{"id":5,"collection":6,"photo":1,"position":0}');
INSERT INTO "changes" VALUES(28,11,'collection_photos',6,'I',NULL,NULL,'{"id":6,"collection":6,"photo":2,"position":1}');
INSERT INTO "changes" VALUES(29,11,'collection_photos',7,'I',NULL,NULL,'{"id":7,"collection":6,"photo":3,"position":2}');
INSERT INTO "changes" VALUES(30,11,'collection_photos',8,'I',NULL,NULL,'{"id":8,"collection":6,"photo":4,"position":3}');
INSERT INTO "changes" VALUES(31,11,'collection_photos',9,'I',NULL,NULL,'{"id":9,"collection":6,"photo":5,"position":4}');
INSERT INTO "changes" VALUES(32,12,'presets',1,'I',NULL,NULL,'{"id":1,"file":"Doux.json","json":"{\n  \"name\": \"Doux\",\n  \"include_wb\": false,\n  \"include_masks\": false,\n  \"edit\": {\n    \"look\": \"Camera\",\n    \"camera_profile\": null,\n    \"lens\": {\n      \"distortion\": true,\n      \"vignetting\": true,\n      \"chromatic\": true\n    },\n    \"geometry\": {\n      \"turns\": 0,\n      \"angle\": 0.0,\n      \"crop\": [\n        0.0,\n        0.0,\n        1.0,\n        1.0\n      ]\n    },\n    \"noise_luma\": 0.0,\n    \"noise_color\": 0.0,\n    \"wb\": \"AsShot\",\n    \"tone\": {\n      \"exposure\": 0.0,\n      \"contrast\": 0.0,\n      \"highlights\": 0.0,\n      \"shadows\": 0.0,\n      \"whites\": 0.0,\n      \"blacks\": 0.0,\n      \"texture\": 0.0,\n      \"clarity\": 0.0,\n      \"saturation\": 0.0\n    },\n    \"vibrance\": 0.0,\n    \"sharpen\": 0.0,\n    \"curves\": {\n      \"rgb\": [\n        [\n          0.0,\n          0.0\n        ],\n        [\n          1.0,\n          1.0\n        ]\n      ],\n      \"r\": [\n        [\n          0.0,\n          0.0\n        ],\n        [\n          1.0,\n          1.0\n        ]\n      ],\n      \"g\": [\n        [\n          0.0,\n          0.0\n        ],\n        [\n          1.0,\n          1.0\n        ]\n      ],\n      \"b\": [\n        [\n          0.0,\n          0.0\n        ],\n        [\n          1.0,\n          1.0\n        ]\n      ]\n    },\n    \"bands\": [\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"sat\": 0.0,\n        \"lum\": 0.0\n      }\n    ],\n    \"grading\": [\n      {\n        \"hue\": 0.0,\n        \"amount\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"amount\": 0.0\n      },\n      {\n        \"hue\": 0.0,\n        \"amount\": 0.0\n      }\n    ],\n    \"masks\": []\n  }\n}"}');
INSERT INTO "changes" VALUES(33,13,'photos',3,'U','rating',2,5);
INSERT INTO "changes" VALUES(34,14,'photos',3,'U','rating',5,2);
INSERT INTO "changes" VALUES(35,15,'reviews',5,'I',NULL,NULL,'{"id":5,"at":1798368910765,"json":"{\"photo\":5,\"name\":\"DSC4.dng\",\"proposed\":{\"look\":\"Camera\",\"camera_profile\":null,\"lens\":{\"distortion\":true,\"vignetting\":true,\"chromatic\":true},\"geometry\":{\"turns\":0,\"angle\":0.0,\"crop\":[0.0,0.0,1.0,1.0]},\"noise_luma\":0.0,\"noise_color\":0.0,\"wb\":\"AsShot\",\"tone\":{\"exposure\":0.4,\"contrast\":0.0,\"highlights\":0.0,\"shadows\":0.0,\"whites\":0.0,\"blacks\":0.0,\"texture\":0.0,\"clarity\":0.0,\"saturation\":0.0},\"vibrance\":0.0,\"sharpen\":0.0,\"curves\":{\"rgb\":[[0.0,0.0],[1.0,1.0]],\"r\":[[0.0,0.0],[1.0,1.0]],\"g\":[[0.0,0.0],[1.0,1.0]],\"b\":[[0.0,0.0],[1.0,1.0]]},\"bands\":[{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0}],\"grading\":[{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0}],\"masks\":[]},\"current\":{\"look\":\"Camera\",\"camera_profile\":null,\"lens\":{\"distortion\":true,\"vignetting\":true,\"chromatic\":true},\"geometry\":{\"turns\":0,\"angle\":0.0,\"crop\":[0.0,0.0,1.0,1.0]},\"noise_luma\":0.0,\"noise_color\":0.0,\"wb\":\"AsShot\",\"tone\":{\"exposure\":0.0,\"contrast\":0.0,\"highlights\":0.0,\"shadows\":0.0,\"whites\":0.0,\"blacks\":0.0,\"texture\":0.0,\"clarity\":0.0,\"saturation\":0.0},\"vibrance\":0.0,\"sharpen\":0.0,\"curves\":{\"rgb\":[[0.0,0.0],[1.0,1.0]],\"r\":[[0.0,0.0],[1.0,1.0]],\"g\":[[0.0,0.0],[1.0,1.0]],\"b\":[[0.0,0.0],[1.0,1.0]]},\"bands\":[{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0},{\"hue\":0.0,\"sat\":0.0,\"lum\":0.0}],\"grading\":[{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0},{\"hue\":0.0,\"amount\":0.0}],\"masks\":[]},\"confidence\":0.0,\"doubts\":[{\"kind\":\"few_examples\",\"score\":0.0,\"message\":\"Aucune retouche comparable.\"}],\"examples\":[],\"question\":\"Plus clair ?\",\"origin\":\"mcp\",\"at\":1798368910765,\"outdated\":false}"}');
CREATE TABLE collection_photos(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    collection INTEGER NOT NULL,
    collection_kind TEXT GENERATED ALWAYS AS ('collection') VIRTUAL,
    photo INTEGER NOT NULL REFERENCES photos(id),
    position INTEGER NOT NULL,
    UNIQUE(collection, photo),
    FOREIGN KEY(collection, collection_kind) REFERENCES nodes(id, kind));
INSERT INTO "collection_photos" VALUES(1,4,4,0);
INSERT INTO "collection_photos" VALUES(2,4,1,1);
INSERT INTO "collection_photos" VALUES(3,4,2,2);
INSERT INTO "collection_photos" VALUES(4,5,2,0);
INSERT INTO "collection_photos" VALUES(5,6,1,0);
INSERT INTO "collection_photos" VALUES(6,6,2,1);
INSERT INTO "collection_photos" VALUES(7,6,3,2);
INSERT INTO "collection_photos" VALUES(8,6,4,3);
INSERT INTO "collection_photos" VALUES(9,6,5,4);
CREATE TABLE contexts(id INTEGER PRIMARY KEY, version INTEGER NOT NULL, json TEXT NOT NULL);
INSERT INTO "contexts" VALUES(1,1,'{}');
INSERT INTO "contexts" VALUES(5,1,'{"version":1,"temp":8555.557,"tint":270.8025,"luma_ev":[-2.7552207,-2.652535,-2.2040038,-1.7896107,-1.4693294,-1.2569859,-1.2232949],"clipped":0.0,"crushed":0.0,"histogram":[0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.01334635,0.04166665,0.044921845,0.044270806,0.04785152,0.04785152,0.053385355,0.050781198,0.05598951,0.058593668,0.05761711,0.06282543,0.062174384,0.06542961,0.06835932,0.06901037,0.0722656,0.08072921,0.0029296873,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0,0.0],"mean_a":0.099036574,"mean_b":-0.036014616,"chroma":0.10538811,"hues":[0.0,0.0,0.0,0.0,0.0,0.0,0.0,1.0]}');
CREATE TABLE edits(
    id INTEGER PRIMARY KEY REFERENCES photos(id),
    json TEXT NOT NULL,
    automatic INTEGER NOT NULL,
    embedded INTEGER NOT NULL,
    edited INTEGER NOT NULL,
    at INTEGER NOT NULL);
INSERT INTO "edits" VALUES(1,'{"look":"Camera","camera_profile":null,"lens":{"distortion":true,"vignetting":true,"chromatic":true},"geometry":{"turns":0,"angle":0.0,"crop":[0.0,0.0,1.0,1.0]},"noise_luma":0.0,"noise_color":0.0,"wb":"AsShot","tone":{"exposure":0.7,"contrast":0.0,"highlights":0.0,"shadows":0.0,"whites":0.0,"blacks":0.0,"texture":0.0,"clarity":0.0,"saturation":0.0},"vibrance":0.0,"sharpen":0.0,"curves":{"rgb":[[0.0,0.0],[1.0,1.0]],"r":[[0.0,0.0],[1.0,1.0]],"g":[[0.0,0.0],[1.0,1.0]],"b":[[0.0,0.0],[1.0,1.0]]},"bands":[{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0}],"grading":[{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0}],"masks":[]}',0,0,1,1798368910715);
INSERT INTO "edits" VALUES(2,'{"look":"Camera","camera_profile":null,"lens":{"distortion":true,"vignetting":true,"chromatic":true},"geometry":{"turns":0,"angle":0.0,"crop":[0.0,0.0,1.0,1.0]},"noise_luma":0.0,"noise_color":0.0,"wb":"AsShot","tone":{"exposure":1.5,"contrast":0.0,"highlights":0.0,"shadows":0.0,"whites":0.0,"blacks":0.0,"texture":0.0,"clarity":0.0,"saturation":0.0},"vibrance":0.0,"sharpen":0.0,"curves":{"rgb":[[0.0,0.0],[1.0,1.0]],"r":[[0.0,0.0],[1.0,1.0]],"g":[[0.0,0.0],[1.0,1.0]],"b":[[0.0,0.0],[1.0,1.0]]},"bands":[{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0}],"grading":[{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0}],"masks":[]}',0,0,1,1798368910717);
CREATE TABLE files(
    id INTEGER PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    hash TEXT,
    missing INTEGER NOT NULL DEFAULT 0);
INSERT INTO "files" VALUES(1,320,1798368910682,'f4bda351ea2e98b485e932dfea6fdb30',NULL,0);
INSERT INTO "files" VALUES(2,320,1798368910683,'56e5429750b263cb249d618ed2ab75ae',NULL,0);
INSERT INTO "files" VALUES(3,320,1798368910683,'1c61caf2ad464509c62c76671e1909d6',NULL,0);
INSERT INTO "files" VALUES(4,320,1798368910684,'32a002a544087712f4ceeacb4d2c1cb1',NULL,0);
INSERT INTO "files" VALUES(5,6860,1798368910682,'56d031630c1a1a6650ea507feaff9348',NULL,0);
CREATE TABLE journal(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    origin TEXT NOT NULL,
    command TEXT NOT NULL,
    label TEXT NOT NULL,
    undoes INTEGER,
    undone_by INTEGER);
INSERT INTO "journal" VALUES(1,1798368910706,'gui','import','Import de photos',NULL,NULL);
INSERT INTO "journal" VALUES(2,1798368910708,'gui','mark','Photo retenue, Note 4, Couleur, Tag « mer », Tag « Été » (2 photos)',NULL,NULL);
INSERT INTO "journal" VALUES(3,1798368910711,'gui','mark','Note 2',NULL,NULL);
INSERT INTO "journal" VALUES(4,1798368910713,'gui','set_edits','Retouche',NULL,NULL);
INSERT INTO "journal" VALUES(5,1798368910716,'gui','set_edits','Retouche',NULL,NULL);
INSERT INTO "journal" VALUES(6,1798368910718,'gui','create_group','Création du groupe « Voyages »',NULL,NULL);
INSERT INTO "journal" VALUES(7,1798368910718,'gui','create_group','Création du groupe « Islande »',NULL,NULL);
INSERT INTO "journal" VALUES(8,1798368910719,'gui','create_group','Création du groupe « Vide »',NULL,NULL);
INSERT INTO "journal" VALUES(9,1798368910719,'gui','create_collection','Création de la collection « Plages »',NULL,NULL);
INSERT INTO "journal" VALUES(10,1798368910720,'gui','create_collection','Création de la collection « Meilleures »',NULL,NULL);
INSERT INTO "journal" VALUES(11,1798368910720,'gui','create_collection','Création de la collection « À trier »',NULL,NULL);
INSERT INTO "journal" VALUES(12,1798368910721,'gui','save_preset','Preset « Doux » créé',NULL,NULL);
INSERT INTO "journal" VALUES(13,1798368910723,'gui','mark','Note 5',NULL,14);
INSERT INTO "journal" VALUES(14,1798368910725,'gui','undo','Annulation : Note 5',13,NULL);
INSERT INTO "journal" VALUES(15,1798368910765,'mcp','propose','Propositions à valider (1)',NULL,NULL);
CREATE TABLE nodes(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK(kind IN ('group', 'collection')),
    parent INTEGER,
    parent_kind TEXT GENERATED ALWAYS AS ('group') VIRTUAL,
    name TEXT NOT NULL,
    position INTEGER NOT NULL,
    UNIQUE(id, kind),
    FOREIGN KEY(parent, parent_kind) REFERENCES nodes(id, kind));
INSERT INTO "nodes" VALUES(1,'group',NULL,'Voyages',0);
INSERT INTO "nodes" VALUES(2,'group',1,'Islande',0);
INSERT INTO "nodes" VALUES(3,'group',NULL,'Vide',1);
INSERT INTO "nodes" VALUES(4,'collection',2,'Plages',0);
INSERT INTO "nodes" VALUES(5,'collection',1,'Meilleures',1);
INSERT INTO "nodes" VALUES(6,'collection',NULL,'À trier',2);
CREATE TABLE pending_sidecars(id INTEGER PRIMARY KEY);
CREATE TABLE photos(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL,
    path_key TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    taken TEXT,
    camera TEXT NOT NULL,
    lens TEXT NOT NULL,
    iso INTEGER,
    focal REAL,
    aperture REAL,
    shutter REAL,
    added INTEGER NOT NULL,
    rating INTEGER NOT NULL DEFAULT 0,
    flag TEXT NOT NULL DEFAULT 'none',
    label TEXT NOT NULL DEFAULT 'none',
    keywords TEXT NOT NULL DEFAULT '[]');
INSERT INTO "photos" VALUES(1,'@DIR@DSC0.ARW','@KEY@dsc0.arw','DSC0.ARW','2025-06-01 10:00:00','Sony ILCE-7M4','FE 35mm F1.4 GM',400,35.0,2.8,0.00125,1798368910706,4,'picked','blue','["mer","Été"]');
INSERT INTO "photos" VALUES(2,'@DIR@DSC1.ARW','@KEY@dsc1.arw','DSC1.ARW','2025-06-02 10:00:00','Sony ILCE-7M4','FE 35mm F1.4 GM',400,35.0,2.8,0.00125,1798368910707,4,'picked','blue','["mer","Été"]');
INSERT INTO "photos" VALUES(3,'@DIR@DSC2.ARW','@KEY@dsc2.arw','DSC2.ARW','2025-06-03 10:00:00','Sony ILCE-7M4','FE 35mm F1.4 GM',400,35.0,2.8,0.00125,1798368910707,2,'none','none','[]');
INSERT INTO "photos" VALUES(4,'@DIR@DSC3.ARW','@KEY@dsc3.arw','DSC3.ARW','2025-06-04 10:00:00','Sony ILCE-7M4','FE 35mm F1.4 GM',400,35.0,2.8,0.00125,1798368910707,0,'none','none','[]');
INSERT INTO "photos" VALUES(5,'@DIR@DSC4.dng','@KEY@dsc4.dng','DSC4.dng','2025-06-05 10:00:00','Test Camera','FE 35mm F1.4 GM',400,35.0,2.8,0.00125,1798368910707,0,'none','none','[]');
CREATE TABLE presets(id INTEGER PRIMARY KEY AUTOINCREMENT, file TEXT NOT NULL UNIQUE, json TEXT NOT NULL);
INSERT INTO "presets" VALUES(1,'Doux.json','{
  "name": "Doux",
  "include_wb": false,
  "include_masks": false,
  "edit": {
    "look": "Camera",
    "camera_profile": null,
    "lens": {
      "distortion": true,
      "vignetting": true,
      "chromatic": true
    },
    "geometry": {
      "turns": 0,
      "angle": 0.0,
      "crop": [
        0.0,
        0.0,
        1.0,
        1.0
      ]
    },
    "noise_luma": 0.0,
    "noise_color": 0.0,
    "wb": "AsShot",
    "tone": {
      "exposure": 0.0,
      "contrast": 0.0,
      "highlights": 0.0,
      "shadows": 0.0,
      "whites": 0.0,
      "blacks": 0.0,
      "texture": 0.0,
      "clarity": 0.0,
      "saturation": 0.0
    },
    "vibrance": 0.0,
    "sharpen": 0.0,
    "curves": {
      "rgb": [
        [
          0.0,
          0.0
        ],
        [
          1.0,
          1.0
        ]
      ],
      "r": [
        [
          0.0,
          0.0
        ],
        [
          1.0,
          1.0
        ]
      ],
      "g": [
        [
          0.0,
          0.0
        ],
        [
          1.0,
          1.0
        ]
      ],
      "b": [
        [
          0.0,
          0.0
        ],
        [
          1.0,
          1.0
        ]
      ]
    },
    "bands": [
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      },
      {
        "hue": 0.0,
        "sat": 0.0,
        "lum": 0.0
      }
    ],
    "grading": [
      {
        "hue": 0.0,
        "amount": 0.0
      },
      {
        "hue": 0.0,
        "amount": 0.0
      },
      {
        "hue": 0.0,
        "amount": 0.0
      }
    ],
    "masks": []
  }
}');
CREATE TABLE reviews(id INTEGER PRIMARY KEY REFERENCES photos(id), at INTEGER NOT NULL, json TEXT NOT NULL);
INSERT INTO "reviews" VALUES(5,1798368910765,'{"photo":5,"name":"DSC4.dng","proposed":{"look":"Camera","camera_profile":null,"lens":{"distortion":true,"vignetting":true,"chromatic":true},"geometry":{"turns":0,"angle":0.0,"crop":[0.0,0.0,1.0,1.0]},"noise_luma":0.0,"noise_color":0.0,"wb":"AsShot","tone":{"exposure":0.4,"contrast":0.0,"highlights":0.0,"shadows":0.0,"whites":0.0,"blacks":0.0,"texture":0.0,"clarity":0.0,"saturation":0.0},"vibrance":0.0,"sharpen":0.0,"curves":{"rgb":[[0.0,0.0],[1.0,1.0]],"r":[[0.0,0.0],[1.0,1.0]],"g":[[0.0,0.0],[1.0,1.0]],"b":[[0.0,0.0],[1.0,1.0]]},"bands":[{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0}],"grading":[{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0}],"masks":[]},"current":{"look":"Camera","camera_profile":null,"lens":{"distortion":true,"vignetting":true,"chromatic":true},"geometry":{"turns":0,"angle":0.0,"crop":[0.0,0.0,1.0,1.0]},"noise_luma":0.0,"noise_color":0.0,"wb":"AsShot","tone":{"exposure":0.0,"contrast":0.0,"highlights":0.0,"shadows":0.0,"whites":0.0,"blacks":0.0,"texture":0.0,"clarity":0.0,"saturation":0.0},"vibrance":0.0,"sharpen":0.0,"curves":{"rgb":[[0.0,0.0],[1.0,1.0]],"r":[[0.0,0.0],[1.0,1.0]],"g":[[0.0,0.0],[1.0,1.0]],"b":[[0.0,0.0],[1.0,1.0]]},"bands":[{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0},{"hue":0.0,"sat":0.0,"lum":0.0}],"grading":[{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0},{"hue":0.0,"amount":0.0}],"masks":[]},"confidence":0.0,"doubts":[{"kind":"few_examples","score":0.0,"message":"Aucune retouche comparable."}],"examples":[],"question":"Plus clair ?","origin":"mcp","at":1798368910765,"outdated":false}');
CREATE TABLE settings(name TEXT PRIMARY KEY, value NOT NULL) WITHOUT ROWID;
CREATE INDEX photos_taken ON photos(taken);
CREATE INDEX files_fingerprint ON files(fingerprint);
CREATE INDEX changes_entry ON changes(entry);
CREATE INDEX nodes_parent ON nodes(parent, parent_kind);
CREATE INDEX collection_photos_photo ON collection_photos(photo);
DELETE FROM "sqlite_sequence";
INSERT INTO "sqlite_sequence" VALUES('journal',15);
INSERT INTO "sqlite_sequence" VALUES('changes',35);
INSERT INTO "sqlite_sequence" VALUES('photos',5);
INSERT INTO "sqlite_sequence" VALUES('nodes',6);
INSERT INTO "sqlite_sequence" VALUES('collection_photos',9);
INSERT INTO "sqlite_sequence" VALUES('presets',1);
PRAGMA user_version = 4;
COMMIT;
PRAGMA foreign_keys = ON;
