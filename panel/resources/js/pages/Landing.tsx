import { usePage } from '@inertiajs/react';

import { Cassette, CassetteLine } from '@/components/cassette';
import { Logo } from '@/components/logo';
import { Footer } from '@/components/terms';
import { LinkButton } from '@/components/ui/button';

const REASONS = [
    {
        colour: 'bg-yellow',
        title: 'Everything once, then only what’s new',
        text: 'It sends only what changed, piece by piece, without filling your disk.',
    },
    { colour: 'bg-mint', title: 'On any server', text: 'A single file, no root. VPS, cPanel or NAS.' },
    {
        colour: 'bg-pink',
        title: 'You hear when a tape stays blank',
        text: 'Respaldo presses record by itself, and tells you when a backup is missing.',
    },
];

export default function Landing({ isNew }: { isNew: boolean }) {
    const { user } = usePage().props;

    return (
        <div className="scheme-light text-ink">
            <main>
                <div className="overflow-hidden bg-lilac">
                    <header className="flex items-center justify-between gap-4 px-4 py-4 lg:px-8">
                        <Logo />
                        <LinkButton variant="quiet" href={user === null ? '/sign-in' : '/shelf'}>
                            {user === null ? 'Sign in' : 'Your shelf'}
                        </LinkButton>
                    </header>
                    <div className="mx-auto max-w-[1400px] px-4 pt-5 lg:px-8 lg:pt-11">
                        <h1 className="heading text-[clamp(42px,8.4vw,124px)] leading-none tracking-[-0.045em]">
                            Once recorded, always there.
                        </h1>
                        <div className="mt-8 grid items-end gap-8 lg:grid-cols-2 lg:gap-12">
                            <div className="grid gap-5 lg:pb-14">
                                <p className="max-w-[44ch] text-xl">
                                    Backups for sites, servers and folders, on your own server. One tape for each of
                                    them.
                                </p>
                                <div className="flex flex-wrap gap-3">
                                    {isNew ? (
                                        <LinkButton variant="primary" href="/setup">
                                            Set it up
                                        </LinkButton>
                                    ) : (
                                        <LinkButton variant="primary" href="/shelf">
                                            Open your shelf
                                        </LinkButton>
                                    )}
                                </div>
                                <p>Free to use, not for sale. Provided as is, at your own risk.</p>
                            </div>
                            <div className="-mb-14">
                                <Cassette colour="bg-orange">
                                    <p className="heading text-[clamp(26px,3vw,40px)]">Online store</p>
                                    <dl>
                                        <CassetteLine name="Records">every day at 03:00</CassetteLine>
                                        <CassetteLine name="Keeps">7 days, 4 weeks, 6 months</CassetteLine>
                                    </dl>
                                </Cassette>
                            </div>
                        </div>
                    </div>
                </div>
                <div className="relative grid border-t-[2.5px] border-ink lg:grid-cols-3">
                    {REASONS.map(({ colour, title, text }) => (
                        <section key={title} className={`${colour} px-4 py-8 lg:px-8 lg:py-11`}>
                            <h2 className="heading text-xl">{title}</h2>
                            <p className="mt-2 max-w-[38ch]">{text}</p>
                        </section>
                    ))}
                </div>
            </main>
            <Footer />
        </div>
    );
}
