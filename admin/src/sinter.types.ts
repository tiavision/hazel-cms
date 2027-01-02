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
  Links as CmsLinks,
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
  DiffField as CmsDiffField,
  Change as CmsChange,
  Space as CmsSpace,
  Content as CmsContent,
  LiveNews as CmsLiveNews,
  Here as CmsHere,
  Place as CmsPlace,
  Marks as CmsMarks,
} from './model';
export type { TypeForm as CmsTypeForm, TypeField as CmsTypeField, TypeInfo as CmsTypeInfo, TypeList as CmsTypeList, Review as CmsReview } from './content-types';
export type { KeyForm as CmsKeyForm } from './api-keys';
export type { About as CmsAbout, Thread as CmsThread, Person as CmsPerson, Typed as CmsTyped, Notice as CmsNotice, Asked as CmsAsked, Marked as CmsMarked, Instead as CmsInstead } from './comments';
export type { Saved as CmsSaved } from './api';
export type { RtCursor as CmsCursor, RtMark as CmsMark } from '@tiavision/sinter-richtext';
export type { Move, DropMove } from '@tiavision/sinter-alloy';

/** `GET /auth/providers` */
export interface Providers {
  items: { id: string; name: string; login_url: string }[];
}

/** `POST /auth/logout` */
export interface Logout {
  redirect: string | null;
}
