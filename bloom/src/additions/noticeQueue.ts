import type { NoticeToast } from "./additionsTypes";

const MAX_ACTIVE_NOTICES = 2;
export const NOTICE_TTL_MS = 6000;

export function enqueueNotice(queue: NoticeToast[], next: NoticeToast): NoticeToast[] {
	const filtered = queue.filter((item) => item.id !== next.id);
	return [next, ...filtered].slice(0, MAX_ACTIVE_NOTICES);
}

export function dismissNotice(queue: NoticeToast[], id: string): NoticeToast[] {
	return queue.filter((item) => item.id !== id);
}

export function pruneExpiredNotices(queue: NoticeToast[], nowMs: number): NoticeToast[] {
	return queue.filter((item) => nowMs - item.createdAt < NOTICE_TTL_MS);
}
