CREATE TABLE IF NOT EXISTS thermal_handoffs (
    id TEXT PRIMARY KEY,
    simulation TEXT NOT NULL UNIQUE,
    measurement TEXT UNIQUE,
    simulation_target TEXT NOT NULL DEFAULT ''
);
