-- Until now "none" meant Forge's own icons; from here it means no icons at all.
UPDATE settings SET value_json = '"forge"' WHERE key = 'appearance.icons' AND value_json = '"none"';
