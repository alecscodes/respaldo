import { CopyBox } from '@/components/copy-box';

/** What to run on a machine. The vault has the same public address as this page. */
export function LinkCommand({ token }: { token?: string }) {
    const end = token === undefined ? '' : ` --token ${token}`;
    return <CopyBox text={`respaldo link ${window.location.origin}${end}`} />;
}
