ALTER TABLE `session_summaries` ADD `source` text DEFAULT 'player' NOT NULL;--> statement-breakpoint
CREATE INDEX `session_summaries_source` ON `session_summaries` (`source`,`day`);