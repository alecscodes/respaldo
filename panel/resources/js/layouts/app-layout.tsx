import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import { Icon, type IconName } from '@/components/icon';
import { Logo } from '@/components/logo';
import { Sign } from '@/components/sign';
import { Footer } from '@/components/terms';
import { Toast } from '@/components/toast';
import { useColours } from '@/lib/colours';
import { isOnShelf } from '@/lib/files';

type Page = { href: string; name: string; icon: IconName };

const PAGES: Page[] = [
    { href: '/shelf', name: 'Shelf', icon: 'shelf' },
    { href: '/archives', name: 'Archives', icon: 'archive' },
    { href: '/machines', name: 'Machines', icon: 'machine' },
    { href: '/activity', name: 'Activity', icon: 'activity' },
    { href: '/settings', name: 'Settings', icon: 'settings' },
];
const ADMIN: Page = { href: '/admin', name: 'Admin', icon: 'admin' };

const ITEM =
    'flex items-center gap-2.5 rounded px-3 py-2.5 font-semibold aria-[current]:scheme-light aria-[current]:bg-yellow aria-[current]:text-ink';

export function AppLayout({ children }: { children: ReactNode }) {
    const colourOf = useColours();
    const { url, props } = usePage();
    const { user, shelf } = props;
    const path = url.split('?')[0];
    const pages = user?.is_admin ? [...PAGES, ADMIN] : PAGES;
    const currentOf = (href: string) => (path === href || path.startsWith(`${href}/`) ? 'page' : undefined);
    const apps = shelf?.apps.filter(isOnShelf) ?? [];

    return (
        <div className="lg:grid lg:grid-cols-[250px_minmax(0,1fr)]">
            <a href="#content" className="sr-only focus:not-sr-only focus:absolute focus:z-10 focus:bg-page focus:p-3">
                Go to the content
            </a>
            <header className="border-ink max-lg:border-b-[2.5px] max-lg:px-4 max-lg:py-3 lg:sticky lg:top-0 lg:h-dvh lg:overflow-y-auto lg:border-r-[2.5px] lg:px-3.5 lg:py-5">
                <Link href="/shelf" className="inline-block rounded lg:mx-2 lg:mb-4">
                    <Logo />
                </Link>
                <nav
                    aria-label="Pages"
                    className="grid border-ink bg-page max-lg:fixed max-lg:inset-x-0 max-lg:bottom-0 max-lg:z-10 max-lg:auto-cols-fr max-lg:grid-flow-col max-lg:border-t-[2.5px] max-lg:p-1.5"
                >
                    {pages.map(({ href, name, icon }) => (
                        <Link
                            key={href}
                            href={href}
                            aria-current={currentOf(href)}
                            className={`${ITEM} max-lg:justify-center max-lg:px-0 max-lg:text-xs`}
                        >
                            <span className="max-lg:hidden">
                                <Icon name={icon} />
                            </span>
                            {name}
                        </Link>
                    ))}
                </nav>
                <nav aria-label="Apps" className="mt-3 border-t-2 border-soft pt-3 max-lg:hidden">
                    {apps.map(({ name, state }) => (
                        <Link
                            key={name}
                            href={`/apps/${name}`}
                            aria-current={currentOf(`/apps/${name}`)}
                            className={ITEM}
                        >
                            <Sign name={state} />
                            <span className="min-w-0 flex-1 truncate">{name}</span>
                            <span className={`${colourOf(name)} h-[18px] w-3 rounded-[3px] border-2 border-night`} />
                        </Link>
                    ))}
                </nav>
                <Link
                    href="/sign-out"
                    method="post"
                    as="button"
                    className={`${ITEM} mt-3 w-full border-ink max-lg:hidden`}
                >
                    <Icon name="leave" />
                    Sign out {user?.name}
                </Link>
            </header>
            <div className="flex min-h-dvh flex-col max-lg:pb-14">
                <main id="content" className="mx-auto w-full max-w-[1400px] flex-1 px-4 py-6 lg:px-8 lg:py-8">
                    <Toast />
                    {shelf === null && (
                        <p
                            role="alert"
                            className="outline-block mb-6 scheme-light bg-orange px-4 py-3 font-semibold text-ink"
                        >
                            The vault does not answer, so this page cannot show your apps and machines. Your backups are
                            not touched by this. Ask the person who runs this server.
                        </p>
                    )}
                    {children}
                </main>
                <Footer />
            </div>
        </div>
    );
}
