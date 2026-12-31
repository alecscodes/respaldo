import { Link } from '@inertiajs/react';
import type { ReactNode } from 'react';

import { Logo } from '@/components/logo';
import { Footer } from '@/components/terms';

/** For the pages before somebody is signed in: a block of colour with a white card on it. */
export function GuestLayout({ title, children }: { title: string; children: ReactNode }) {
    return (
        <div className="flex min-h-dvh flex-col">
            <main className="flex-1 bg-lilac px-4 py-6 lg:px-8">
                <Link href="/" className="inline-block rounded text-night">
                    <Logo />
                </Link>
                <div className="rounded-big mx-auto my-8 grid max-w-[520px] gap-5 border-[2.5px] border-ink bg-page p-5 sm:p-8">
                    <h1 className="heading text-3xl">{title}</h1>
                    {children}
                </div>
            </main>
            <Footer />
        </div>
    );
}
