ALTER TABLE turns ADD COLUMN agent TEXT;
ALTER TABLE heads ADD COLUMN agent TEXT;

UPDATE turns SET engine = 'acp', agent = 'opencode' WHERE engine = 'opencode';
UPDATE turns SET engine = 'acp', agent = 'cursor' WHERE engine = 'cursor_agent';
UPDATE heads SET engine = 'acp', agent = 'opencode' WHERE engine = 'opencode';
UPDATE heads SET engine = 'acp', agent = 'cursor' WHERE engine = 'cursor_agent';

UPDATE sessions
SET settings_json = json_set(
    settings_json,
    '$.engine', 'acp',
    '$.acp', json_object('agent', 'opencode', 'options', json_object())
)
WHERE json_valid(settings_json) AND json_extract(settings_json, '$.engine') = 'opencode';

UPDATE sessions
SET settings_json = json_set(
    settings_json,
    '$.engine', 'acp',
    '$.acp', json_object('agent', 'cursor', 'options', json_object())
)
WHERE json_valid(settings_json) AND json_extract(settings_json, '$.engine') = 'cursor_agent';
