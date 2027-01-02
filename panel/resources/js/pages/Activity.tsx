import { Link } from '@inertiajs/react';

import { Row } from '@/components/row';
import { AppLayout } from '@/layouts/app-layout';
import { useDates } from '@/lib/format';

type Entry = {
    id: number;
    actor: string;
    account: string;
    text: string;
    ip_address: string | null;
    created_at: string;
};
type Props = { entries: { data: Entry[]; prev_page_url: string | null; next_page_url: string | null } };

export default function Activity({ entries }: Props) {
    const { moment } = useDates();
    return (
        <AppLayout>
            <div className="grid gap-7">
                <div className="grid gap-3">
                    <h1 className="heading text-[clamp(32px,4.4vw,60px)]">Activity</h1>
                    <p>Everything that was changed in your account: when, by whom and from which address.</p>
                </div>
                <ul className="border-t-2 border-soft">
                    {entries.data.map((entry) => (
                        <Row key={entry.id}>
                            <span className="heading w-52 max-sm:w-full">{moment(entry.created_at)}</span>
                            <span className="min-w-56 flex-1">{entry.text}</span>
                            <span className="text-muted">
                                {entry.actor}
                                {entry.ip_address !== null && `, ${entry.ip_address}`}
                            </span>
                        </Row>
                    ))}
                </ul>
                <nav aria-label="Older and newer" className="flex gap-6 font-bold">
                    {entries.prev_page_url !== null && (
                        <Link href={entries.prev_page_url} className="underline">
                            Newer
                        </Link>
                    )}
                    {entries.next_page_url !== null && (
                        <Link href={entries.next_page_url} className="underline">
                            Older
                        </Link>
                    )}
                </nav>
            </div>
        </AppLayout>
    );
}
