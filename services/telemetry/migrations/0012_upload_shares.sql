CREATE TABLE `upload_shares` (
	`day` integer NOT NULL,
	`kind` text NOT NULL,
	`source` text NOT NULL,
	`uploads` integer DEFAULT 0 NOT NULL,
	`bytes` integer DEFAULT 0 NOT NULL,
	PRIMARY KEY(`day`, `kind`, `source`)
);
