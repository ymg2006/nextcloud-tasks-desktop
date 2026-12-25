ALTER TABLE task_lists ADD COLUMN can_delete INTEGER CHECK(can_delete IN (0,1));
