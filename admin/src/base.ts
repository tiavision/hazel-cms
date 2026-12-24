/**
 * The CMS's base path as the build writes it. The server replaces this text with its real base path
 * (`''` or `/cms`) once at startup, in every file of the build, so one build serves any mount point.
 * Pages write it literally (`/__sintera__/admin/…`), since `data-sn-path` and links are not expressions.
 */
export const BASE = '/__sintera__';
export const API = `${BASE}/admin/api`;
export const ADMIN = `${BASE}/admin`;
