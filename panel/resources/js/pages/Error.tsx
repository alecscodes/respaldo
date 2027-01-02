import { LinkButton } from '@/components/ui/button';
import { GuestLayout } from '@/layouts/guest-layout';

const TITLES: Record<number, string> = {
    403: 'This link does not work',
    404: 'There is nothing here',
    429: 'Too many tries',
    503: 'The vault does not answer',
};

const TEXTS: Record<number, string> = {
    403: 'It is too old, or a part of it is missing. Ask for a new one.',
    404: 'The address is wrong, or it belongs to somebody else.',
    429: 'Wait a minute, then try again.',
    503: 'Your backups are not touched by this. Try again in a minute, or ask the person who runs this server.',
};

export default function Error({ error }: { error: { status: number; message: string } }) {
    return (
        <GuestLayout title={TITLES[error.status] ?? 'Something went wrong'}>
            <p>{TEXTS[error.status] ?? 'It is written in the log of the server. Try again in a minute.'}</p>
            <LinkButton href="/">Go back to the start</LinkButton>
        </GuestLayout>
    );
}
