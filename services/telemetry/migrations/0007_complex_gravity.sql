CREATE TABLE `store_titles` (
	`id` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`store` text NOT NULL,
	`store_app_id` text NOT NULL,
	`day` integer NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX `store_titles_key` ON `store_titles` (`store`,`store_app_id`);--> statement-breakpoint
CREATE INDEX `store_titles_day` ON `store_titles` (`day`);