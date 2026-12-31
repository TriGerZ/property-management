-- Keep corrections to a single due separate from lease term history.
CREATE TABLE due_snapshot_changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    due_id bigint NOT NULL REFERENCES rent_dues(id),
    kind text NOT NULL CHECK (kind IN ('terms','identity')),
    reason text NOT NULL CHECK (length(trim(reason)) > 0),
    before_state jsonb NOT NULL CHECK (jsonb_typeof(before_state) = 'object'),
    after_state jsonb NOT NULL CHECK (jsonb_typeof(after_state) = 'object'),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    CHECK (before_state <> after_state)
);
CREATE INDEX due_snapshot_changes_due_id ON due_snapshot_changes(due_id,id);
