ALTER TABLE `session_summaries` ADD `upscaling_mode` text;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `upscaling_method` text;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `frame_generation` integer;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `frame_generation_method` text;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `game_integrated` integer;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `thermal_state` text;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `base_fps` real;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `displayed_fps` real;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `generated_frames` integer;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `generated_share` real;--> statement-breakpoint
ALTER TABLE `session_summaries` ADD `fallback_count` integer;