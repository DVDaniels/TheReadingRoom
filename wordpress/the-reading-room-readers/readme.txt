=== The Reading Room readers ===
Contributors: dvdaniels
Requires at least: 6.2
Tested up to: 6.9
Requires PHP: 7.4
Stable tag: 1.0.1
License: GPLv2 or later

Keeps the "Fellow readers" blogroll for The Reading Room app.

== Description ==

People who read with The Reading Room can add their blog to a shared list from the app (Discover › Fellow readers). Each sign-up waits until you approve it, in the app or under Fellow readers in wp-admin. The approved list is public at /wp-json/reading-room/v1/readers, and a GitHub Action copies it to readingroomapp.com/lists/readers every hour.

Stored: the name, blog address, feed, one line and up to three topics a person chose to show, plus a hash of the key their app keeps so they can change or remove their entry. Leaving deletes the entry for good. No IP addresses are stored (sign-ups are limited to five an hour per connection, using a salted hash kept for one hour).

You get an email for each new sign-up, and, like comments, a count on Fellow readers in the wp-admin menu and the toolbar while anyone is waiting. Approve or turn down each one right from the list.
