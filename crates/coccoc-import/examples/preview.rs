use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let user_data = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .or_else(coccoc_import::default_coccoc_user_data_dir)
        .ok_or("CocCoc User Data directory not found; pass it as the first argument")?;

    let profiles = coccoc_import::discover_profiles(&user_data)?;
    println!(
        "Found {} profiles under {}",
        profiles.len(),
        user_data.display()
    );
    for profile in profiles {
        match coccoc_import::preview_profile(&profile) {
            Ok(preview) => println!(
                "{}: {} HTTP(S) bookmarks, {} HTTP(S) history entries, {} skipped bookmarks, {} skipped history entries, search engine={}",
                preview.profile_name,
                preview.bookmarks.len(),
                preview.history.len(),
                preview.skipped_bookmarks,
                preview.skipped_history,
                preview
                    .settings
                    .default_search_engine
                    .as_deref()
                    .unwrap_or("unchanged")
            ),
            Err(error) => eprintln!("{}: preview failed: {error}", profile.name),
        }
    }
    Ok(())
}
