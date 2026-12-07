import type { Schemas } from '../api.ts';

export type OfflineAccount = Pick<
	Schemas['AccountOut'],
	| 'access'
	| 'archived'
	| 'balance'
	| 'below_limit'
	| 'currency'
	| 'hidden'
	| 'id'
	| 'initial_balance'
	| 'name'
	| 'shared'
	| 'sort_order'
	| 'type'
> &
	Pick<Schemas['AccountOut'], 'balance_limit' | 'balance_main'>;

export type OfflineCategory = Pick<Schemas['CategoryOut'], 'archived' | 'color' | 'icon' | 'id' | 'kind' | 'name' | 'system'>;

export type OfflineTag = Pick<Schemas['TagOut'], 'archived' | 'id' | 'name'>;

type OfflineCategoryRef = Pick<Schemas['CategoryRef'], 'id' | 'name' | 'system'> & Pick<Schemas['CategoryRef'], 'original' | 'owner'>;
type OfflineInstallment = Pick<Schemas['InstallmentOut'], 'n' | 'no' | 'paid' | 'plan_id' | 'remaining_after' | 'total'>;

export type OfflineEntry = Pick<
	Schemas['EntryOut'],
	| 'account_id'
	| 'amount'
	| 'created_by_me'
	| 'currency'
	| 'description'
	| 'id'
	| 'is_split_parent'
	| 'kind'
	| 'main_currency'
	| 'occurred_at'
	| 'occurred_local'
	| 'one_sided_transfer'
	| 'planned'
	| 'review_state'
	| 'shared'
	| 'tags'
	| 'time_known'
	| 'when'
> & {
	amount_main?: Schemas['EntryOut']['amount_main'];
	category?: OfflineCategoryRef | null;
	installment?: OfflineInstallment | null;
	occurrence_date?: Schemas['EntryOut']['occurrence_date'];
	projection?: Schemas['EntryOut']['projection'];
	split_parent_id?: Schemas['EntryOut']['split_parent_id'];
	transfer_pair_id?: Schemas['EntryOut']['transfer_pair_id'];
};

export type OfflineProfile = {
	userId: string;
	display_name: string;
	hidden_accounts: string[];
	language: string;
	main_currency: string;
	month_start_day: number;
	theme: string;
	timezone: string;
};

export type OfflinePreference = {
	userId: string;
	enabled: boolean;
	persistence: 'granted' | 'denied' | 'unsupported' | 'unknown';
};

export type OfflineSnapshot = {
	key: string;
	userId: string;
	from: string;
	to: string;
	kind: 'rolling' | 'extra';
	summaryExclude: string;
	entries: OfflineEntry[];
	summary: Schemas['SummaryOut'] | null;
	summaryWithPlanned?: Schemas['SummaryOut'] | null;
	accounts: OfflineAccount[];
	categories: OfflineCategory[];
	tags: OfflineTag[];
	capturedStartedAt: string;
	capturedAt: string;
};

export type CachedOfflineSnapshot = Omit<OfflineSnapshot, 'summary'> & { summary: Schemas['SummaryOut'] | null };

export type OfflineCoverageRange = Pick<OfflineSnapshot, 'key' | 'from' | 'to' | 'kind' | 'capturedAt'>;

export type OfflineCoverage = {
	userId: string;
	ranges: OfflineCoverageRange[];
	lastAttemptAt: string | null;
	lastSuccessfulAt: string | null;
	lastError: 'network' | 'server' | 'storage' | null;
};

export function offlineProfile(me: Schemas['MeOut']): OfflineProfile {
	return {
		userId: me.id,
		display_name: me.display_name,
		hidden_accounts: [...me.hidden_accounts],
		language: me.language,
		main_currency: me.main_currency,
		month_start_day: me.month_start_day,
		theme: me.theme,
		timezone: me.timezone
	};
}

export function offlineAccount(account: Schemas['AccountOut']): OfflineAccount {
	return {
		access: account.access,
		archived: account.archived,
		balance: account.balance,
		below_limit: account.below_limit,
		currency: account.currency,
		hidden: account.hidden,
		id: account.id,
		initial_balance: account.initial_balance,
		name: account.name,
		shared: account.shared,
		sort_order: account.sort_order,
		type: account.type,
		...(account.balance_limit !== undefined ? { balance_limit: account.balance_limit } : {}),
		...(account.balance_main !== undefined ? { balance_main: account.balance_main } : {})
	};
}

export function offlineCategory(category: Schemas['CategoryOut']): OfflineCategory {
	return {
		archived: category.archived,
		color: category.color,
		icon: category.icon,
		id: category.id,
		kind: category.kind,
		name: category.name,
		system: category.system
	};
}

export function offlineTag(tag: Schemas['TagOut']): OfflineTag {
	return { archived: tag.archived, id: tag.id, name: tag.name };
}

function offlineCategoryRef(category: Schemas['CategoryRef']): OfflineCategoryRef {
	return {
		id: category.id,
		name: category.name,
		system: category.system,
		...(category.original !== undefined ? { original: category.original } : {}),
		...(category.owner !== undefined ? { owner: category.owner } : {})
	};
}

function offlineInstallment(installment: Schemas['InstallmentOut']): OfflineInstallment {
	return {
		n: installment.n,
		no: installment.no,
		paid: installment.paid,
		plan_id: installment.plan_id,
		remaining_after: installment.remaining_after,
		total: installment.total
	};
}

export function offlineEntry(entry: Schemas['EntryOut']): OfflineEntry {
	return {
		account_id: entry.account_id,
		amount: entry.amount,
		created_by_me: entry.created_by_me,
		currency: entry.currency,
		description: entry.description,
		id: entry.id,
		is_split_parent: entry.is_split_parent,
		kind: entry.kind,
		main_currency: entry.main_currency,
		occurred_at: entry.occurred_at,
		occurred_local: entry.occurred_local,
		one_sided_transfer: entry.one_sided_transfer,
		planned: entry.planned,
		review_state: entry.review_state,
		shared: entry.shared,
		tags: entry.tags.map((tag) => ({ id: tag.id, name: tag.name })),
		time_known: entry.time_known,
		when: entry.when,
		...(entry.amount_main !== undefined ? { amount_main: entry.amount_main } : {}),
		...(entry.category === undefined ? {} : { category: entry.category === null ? null : offlineCategoryRef(entry.category) }),
		...(entry.installment === undefined ? {} : { installment: entry.installment === null ? null : offlineInstallment(entry.installment) }),
		...(entry.occurrence_date !== undefined ? { occurrence_date: entry.occurrence_date } : {}),
		...(entry.projection ? { projection: { freq: entry.projection.freq, variable: entry.projection.variable } } : {}),
		...(entry.split_parent_id !== undefined ? { split_parent_id: entry.split_parent_id } : {}),
		...(entry.transfer_pair_id !== undefined ? { transfer_pair_id: entry.transfer_pair_id } : {})
	};
}

export const snapshotKey = (userId: string, from: string, to: string) => `${userId}:${from}:${to}`;
