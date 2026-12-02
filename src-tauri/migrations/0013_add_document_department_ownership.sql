ALTER TABLE documents
  ADD COLUMN department_id TEXT REFERENCES departments(id);

CREATE INDEX IF NOT EXISTS idx_documents_department_status_date
  ON documents(department_id, status, document_date DESC);

-- Backfill only exact, canonical department names after normalizing case,
-- surrounding whitespace, underscores, hyphens, and repeated spaces. Values
-- outside this explicit list intentionally remain NULL.
UPDATE documents
SET department_id = CASE
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'administration' THEN 'administration'
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'finance' THEN 'finance'
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'youth' THEN 'youth'
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'sunday school' THEN 'sunday-school'
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'choir' THEN 'choir'
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'media' THEN 'media'
  WHEN lower(trim(replace(replace(replace(replace(replace(department, '-', ' '), '_', ' '), '  ', ' '), '  ', ' '), '  ', ' '))) = 'spiritual service' THEN 'spiritual-service'
  ELSE NULL
END
WHERE department_id IS NULL;
