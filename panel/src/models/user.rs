use laravel::auth::{Access, Authenticatable, RememberToken, TwoFactorCredentials, policy};
use laravel::crypt::Encrypted;
use laravel::hash::PasswordHash;
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

#[model(route_key = "name")]
#[derive(Authenticatable)]
pub struct User {
    pub id: u64,
    /// Also the account: every id in the vault starts with it. It never changes.
    #[auth(username)]
    pub name: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    #[serde(skip)]
    pub two_factor: Option<Encrypted<TwoFactorCredentials>>,
    pub is_admin: bool,
    #[default]
    pub time_zone: String,
    #[default]
    pub quiet_from: String,
    #[default]
    pub quiet_until: String,
    pub terms_accepted_at: Timestamp,
    pub summary_sent_at: Option<Timestamp>,
    /// A closed user cannot sign in. The backups stay.
    pub closed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

pub struct UserPolicy;

#[policy]
impl UserPolicy {
    /// The pages for the whole server. Others do not learn that they exist.
    pub fn administer(user: &User) -> Access {
        if user.is_admin {
            Access::allow()
        } else {
            Access::deny_as_not_found()
        }
    }

    /// Somebody who closes their own user could lock everybody out.
    pub fn close(user: &User, other: &User) -> Access {
        if user.is_admin && user.id != other.id {
            Access::allow()
        } else {
            Access::deny_as_not_found()
        }
    }
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        let credentials = TwoFactorCredentials::generate().expect("the system gives random numbers");
        create!(User {
            name: fake.unique().slug(),
            password: "correct horse battery",
            two_factor: credentials,
            is_admin: false,
            terms_accepted_at: laravel::now(),
        })
    }
}
