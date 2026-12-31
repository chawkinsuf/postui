//! What a name on a command line means (suite triage spec 2026-12-30 §3): a
//! request, a folder or a space, by its path as `postui requests` lists it
//! or by its display name.

use super::CliError;
use super::mask::Mask;
use super::read::no_such_space;
use postui_core::order;
use postui_core::project::Project;
use postui_core::storage::space_of;

/// What a name names: full slugs, with no trailing slash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    Request(String),
    Folder(String),
    Space(String),
}

impl Target {
    /// The slug as typed on a command line: a folder's ends in `/`.
    pub(super) fn typed(&self) -> String {
        match self {
            Target::Request(slug) | Target::Space(slug) => slug.clone(),
            Target::Folder(path) => order::folder_entry(path),
        }
    }

    /// Whether request `slug` is this one or in it.
    pub(super) fn holds(&self, slug: &str) -> bool {
        match self {
            Target::Request(own) => slug == own,
            Target::Folder(path) | Target::Space(path) => order::relative(slug, path).is_some(),
        }
    }
}

/// Why a name names no one thing.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unnamed {
    Nothing,
    /// Each thing it matches as [`Target::typed`] gives it, in sidebar order.
    Several(Vec<String>),
}

/// What `name` names in `spaces` (N3): the thing with that full slug, else
/// with that path inside a space, else with that display name, exact before
/// ignoring case. The first of these that matches anything decides, and
/// more than one match there is [`Unnamed::Several`] (N4). A trailing `/`
/// means a folder or a space; without one a request beats the folder of its
/// own path.
pub(super) fn resolve(project: &Project, spaces: &[String], name: &str) -> Result<Target, Unnamed> {
    if name.is_empty() {
        return Err(Unnamed::Nothing);
    }
    let stem = name.strip_suffix('/').unwrap_or(name);
    let slashed = stem != name;
    let inside = |slug: &str| space_of(slug).is_some_and(|own| spaces.iter().any(|s| s == own));
    let requests = || project.requests().iter().filter(|r| inside(&r.slug));
    let folders = || project.folders().iter().filter(|f| inside(&f.path));

    let by_path = |same: &dyn Fn(&str) -> bool| {
        let requests: Vec<&str> =
            requests().map(|r| r.slug.as_str()).filter(|slug| !slashed && same(slug)).collect();
        let folders = folders()
            .map(|f| f.path.as_str())
            .filter(|path| same(path) && !requests.contains(path));
        let spaces = spaces.iter().filter(|space| same(space)).cloned();
        spaces
            .map(Target::Space)
            .chain(folders.map(|path| Target::Folder(path.to_string())))
            .chain(requests.iter().map(|slug| Target::Request(slug.to_string())))
            .collect::<Vec<Target>>()
    };
    let by_display_name = |same: &dyn Fn(&str, &str) -> bool| {
        // The listing shows a folder's name with a `/` after it.
        let container = |shown: &str| same(shown, name) || same(shown, stem);
        let requests = requests().filter(|r| same(r.display_name(), name));
        let folders = folders().filter(|f| container(f.display_name()));
        let spaces = spaces.iter().filter(|space| container(&project.space_name(space)));
        spaces
            .map(|space| Target::Space(space.clone()))
            .chain(folders.map(|f| Target::Folder(f.path.clone())))
            .chain(requests.map(|r| Target::Request(r.slug.clone())))
            .collect::<Vec<Target>>()
    };

    let any = |found: Vec<Target>| (!found.is_empty()).then_some(found);
    let mut found = any(by_path(&|slug| slug == stem))
        .or_else(|| any(by_path(&|slug| slug.split_once('/').is_some_and(|(_, rel)| rel == stem))))
        .or_else(|| any(by_display_name(&|shown, typed| shown == typed)))
        .or_else(|| any(by_display_name(&|shown, typed| shown.eq_ignore_ascii_case(typed))))
        .ok_or(Unnamed::Nothing)?;
    if found.len() == 1 {
        return Ok(found.remove(0));
    }
    let sidebar = spaces.iter().flat_map(|space| {
        let order = order::space_order(project.meta(), space);
        let drawn = order::drawn_entries(project.requests(), project.folders(), order, space);
        let entries = drawn.into_iter().map(move |entry| format!("{space}/{entry}"));
        std::iter::once(space.clone()).chain(entries)
    });
    let found: Vec<String> = found.iter().map(Target::typed).collect();
    Err(Unnamed::Several(sidebar.filter(|typed| found.contains(typed)).collect()))
}

/// The error for `name`, which is `several` things: one of them has to be
/// given, `or` something else that tells them apart.
pub(super) fn names_several(mask: &Mask, name: &str, several: &[String], or: &str) -> CliError {
    let (n, listed) = (several.len(), several.join(", "));
    CliError::new(
        mask.apply(&format!("\"{name}\" names {n} things: {listed}; give one of those{or}")),
    )
}

/// The slug of the space `wanted` names, for `--space` (N9): its slug, else
/// its display name, exact before ignoring case.
pub(super) fn space(project: &Project, wanted: &str) -> Result<String, CliError> {
    let spaces = |same: &dyn Fn(&str) -> bool| {
        let found: Vec<&str> =
            project.spaces().iter().map(String::as_str).filter(|slug| same(slug)).collect();
        (!found.is_empty()).then_some(found)
    };
    let found = spaces(&|slug| slug == wanted)
        .or_else(|| spaces(&|slug| project.space_name(slug) == wanted))
        .or_else(|| {
            spaces(&|slug| {
                slug.eq_ignore_ascii_case(wanted)
                    || project.space_name(slug).eq_ignore_ascii_case(wanted)
            })
        })
        .ok_or_else(|| no_such_space(wanted))?;
    match found.as_slice() {
        [one] => Ok(one.to_string()),
        several => Err(CliError::new(format!(
            "\"{wanted}\" names {} spaces: {}; give one of those",
            several.len(),
            several.join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Spaces customer ("Customer API") and admin ("Admin"). In customer a
    /// request `invoices` stands beside the folder `invoices` ("Invoices"),
    /// and the request `pay` and the folder `billing` are both "Payments".
    fn project(root: &Path) -> Project {
        let put = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "project.toml",
            "name = \"T\"\nspaces = [\"customer\", \"admin\"]\n\n\
             [space.customer]\nname = \"Customer API\"\n\n[space.admin]\nname = \"Admin\"\n",
        );
        put("requests/customer/invoices/.folder.toml", "name = \"Invoices\"\n");
        put("requests/customer/billing/.folder.toml", "name = \"Payments\"\n");
        for (slug, name) in [
            ("customer/billing/list", "List payments"),
            ("customer/pay", "Payments"),
            ("customer/invoices/get", "Get invoice"),
            ("customer/invoices/old/list", "List"),
            ("customer/invoices", "Invoices page"),
            ("customer/health", "Health"),
            ("admin/invoices/get", "Get invoice"),
            ("admin/health", "health"),
        ] {
            put(
                &format!("requests/{slug}.toml"),
                &format!("name = \"{name}\"\nmethod = \"GET\"\nurl = \"http://x\"\n"),
            );
        }
        Project::open_read_only(root.to_path_buf()).unwrap().0
    }

    fn request(slug: &str) -> Result<Target, Unnamed> {
        Ok(Target::Request(slug.into()))
    }

    fn folder(path: &str) -> Result<Target, Unnamed> {
        Ok(Target::Folder(path.into()))
    }

    fn whole(space: &str) -> Result<Target, Unnamed> {
        Ok(Target::Space(space.into()))
    }

    fn several(typed: &[&str]) -> Result<Target, Unnamed> {
        Err(Unnamed::Several(typed.iter().map(|t| t.to_string()).collect()))
    }

    /// N3, N4: a full slug, else a path inside a space, else a display name,
    /// exact before ignoring case; the first of these that matches decides.
    #[test]
    fn a_name_is_a_path_then_a_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        let both = &["customer", "admin"][..];
        let (customer, admin) = (&["customer"][..], &["admin"][..]);
        let nothing = || Err(Unnamed::Nothing);
        for (spaces, name, want) in [
            (both, "customer/invoices/get", request("customer/invoices/get")),
            (both, "customer/invoices", request("customer/invoices")),
            (both, "customer/invoices/", folder("customer/invoices")),
            (both, "customer", whole("customer")),
            (both, "customer/", whole("customer")),
            (customer, "invoices/", folder("customer/invoices")),
            (both, "invoices/get", several(&["customer/invoices/get", "admin/invoices/get"])),
            (admin, "invoices/get", request("admin/invoices/get")),
            (admin, "Get invoice", request("admin/invoices/get")),
            (admin, "get INVOICE", request("admin/invoices/get")),
            (both, "Health", request("customer/health")),
            (both, "HEALTH", several(&["customer/health", "admin/health"])),
            (both, "Customer API", whole("customer")),
            (customer, "admin/health", nothing()),
            (both, "nope", nothing()),
            (both, "", nothing()),
            // The request beats the folder of its own path only: admin's
            // folder is another thing.
            (both, "invoices", several(&["customer/invoices", "admin/invoices/"])),
            // A folder as the listing shows it, by its display name.
            (both, "Invoices", folder("customer/invoices")),
            (both, "Invoices/", folder("customer/invoices")),
            (both, "INVOICES", several(&["customer/invoices/", "admin/invoices/"])),
            // A request beats a folder by path only, not by display name.
            (both, "Payments", several(&["customer/pay", "customer/billing/"])),
            (both, "Payments/", folder("customer/billing")),
            (both, "customer/health/", nothing()),
            (both, "/", nothing()),
        ] {
            let spaces: Vec<String> = spaces.iter().map(|s| s.to_string()).collect();
            assert_eq!(resolve(&project, &spaces, name), want, "{name:?} in {spaces:?}");
        }
    }

    /// N3: a request may be called `/`, which the listing shows like any
    /// other display name.
    #[test]
    fn a_request_called_slash_is_named_by_it() {
        let dir = tempfile::tempdir().unwrap();
        project(dir.path());
        std::fs::write(
            dir.path().join("requests/customer/root.toml"),
            "name = \"/\"\nmethod = \"GET\"\nurl = \"http://x\"\n",
        )
        .unwrap();
        let project = Project::open_read_only(dir.path().to_path_buf()).unwrap().0;
        assert_eq!(resolve(&project, project.spaces(), "/"), request("customer/root"));
        assert_eq!(resolve(&project, project.spaces(), ""), Err(Unnamed::Nothing));
    }

    /// N1: a folder is every request in it and in its folders, a space every
    /// one of its own; neither takes in a neighbour whose slug starts alike.
    #[test]
    fn a_target_holds_what_is_in_it() {
        let folder = Target::Folder("customer/invoices".into());
        assert!(folder.holds("customer/invoices/get"));
        assert!(folder.holds("customer/invoices/old/list"));
        assert!(!folder.holds("customer/invoices"));
        assert!(!folder.holds("customer/invoices-old/x"));
        let space = Target::Space("customer".into());
        assert!(space.holds("customer/health") && !space.holds("customer-b/health"));
        let request = Target::Request("customer/invoices".into());
        assert!(request.holds("customer/invoices") && !request.holds("customer/invoices/get"));
    }

    /// N8: what a target is typed as names it again.
    #[test]
    fn a_target_as_typed_names_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let project = project(dir.path());
        for (target, typed) in [
            (Target::Request("customer/invoices".into()), "customer/invoices"),
            (Target::Folder("customer/invoices".into()), "customer/invoices/"),
            (Target::Space("customer".into()), "customer"),
        ] {
            assert_eq!(target.typed(), typed);
            assert_eq!(resolve(&project, project.spaces(), typed), Ok(target));
        }
    }

    /// N9: `--space` takes a slug, else a display name, exact before
    /// ignoring case; a name two spaces share is refused, as N4 has it.
    #[test]
    fn a_space_is_its_slug_or_its_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let shop = project(dir.path());
        for wanted in ["customer", "Customer API", "customer api", "CUSTOMER"] {
            assert_eq!(space(&shop, wanted).unwrap(), "customer", "{wanted}");
        }
        let err = |project: &Project, wanted: &str| space(project, wanted).unwrap_err().message;
        assert_eq!(err(&shop, "nope"), "no such space \"nope\" in this project");

        std::fs::write(
            dir.path().join("project.toml"),
            "spaces = [\"customer\", \"admin\"]\n\n[space.customer]\nname = \"API\"\n\n\
             [space.admin]\nname = \"API\"\n",
        )
        .unwrap();
        let twins = Project::open_read_only(dir.path().to_path_buf()).unwrap().0;
        assert_eq!(space(&twins, "admin").unwrap(), "admin");
        assert_eq!(
            err(&twins, "API"),
            "\"API\" names 2 spaces: customer, admin; give one of those"
        );
    }
}
