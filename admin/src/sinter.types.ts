import type {} from '@tiaforge-ui/temper/sinter';

export type {
  Field as CmsField,
  Widget as CmsWidget,
  Column as CmsColumn,
  FormErrors as CmsFormErrors,
  Draft as CmsDraft,
  Status as CmsStatus,
  Choice as CmsChoice,
  Form as CmsForm,
  Ref as CmsRef,
  Titles as CmsTitles,
  SavedLike as CmsEntryLike,
  RevisionInfo as CmsRevision,
  RevisionFull as CmsRevisionFull,
  MediaItem as CmsMedia,
  Pick as CmsPick,
  WebhookForm as CmsWebhookForm,
  ModelChoice as CmsModelChoice,
  TreeNode as CmsTreeNode,
  Backlink as CmsBacklink,
  PageType as CmsPageType,
  Variant as CmsVariant,
  LocaleChip as CmsLocaleChip,
  ScheduleForm as CmsScheduleForm,
  BlockKind as CmsBlockKind,
  MovePlan as CmsMovePlan,
  BlockRow as CmsBlockRow,
  ModelLike as CmsModelLike,
  Comparison as CmsComparison,
  Change as CmsChange,
  Space as CmsSpace,
} from './model';
export type { Saved as CmsSaved } from './api';
export type { Move, DropMove } from '@tiavision/sinter-alloy';

/** `GET /auth/providers` */
export interface Providers {
  items: { id: string; name: string; login_url: string }[];
}

/** `POST /auth/logout` */
export interface Logout {
  redirect: string | null;
}
