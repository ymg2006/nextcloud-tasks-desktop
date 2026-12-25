ALTER TABLE task_lists ADD COLUMN can_create INTEGER CHECK(can_create IN (0,1));
